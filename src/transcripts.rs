//! Incremental counter of MCP tool calls in Claude Code transcripts (`*.jsonl`).
//!
//! A tool call shows up as `"name":"mcp__<server>__<tool>"`. Escaped copies of that text
//! (inside strings) have a backslash before the quotes, so they do not match.
//! Files are read once and then only their new bytes, so polling stays cheap even for
//! transcripts of hundreds of MB.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const PATTERN: &[u8] = b"\"name\":\"mcp__";
const MAX_SERVER_LEN: usize = 80;
/// Bytes kept between chunks so a match split across two reads is still found.
const CARRY: usize = PATTERN.len() + MAX_SERVER_LEN + 2;
const CHUNK: usize = 1 << 20;

#[derive(Default)]
pub struct Counter {
    offset: u64,
    carry: Vec<u8>,
    counts: HashMap<String, u32>,
}

impl Counter {
    /// Feeds the next bytes of the file, in order.
    pub fn feed(&mut self, chunk: &[u8]) {
        let carried = self.carry.len();
        let mut buf = std::mem::take(&mut self.carry);
        buf.extend_from_slice(chunk);

        let mut i = 0;
        while let Some(rel) = find(&buf[i..], PATTERN) {
            let start = i + rel + PATTERN.len();
            let window = &buf[start..buf.len().min(start + MAX_SERVER_LEN + 2)];
            match find(window, b"__") {
                Some(len) => {
                    let end = start + len + 2;
                    // Matches that end inside the carried prefix were already counted.
                    if end > carried
                        && let Ok(server) = std::str::from_utf8(&buf[start..start + len])
                        && !server.is_empty()
                    {
                        *self.counts.entry(server.to_string()).or_insert(0) += 1;
                    }
                    i = start + len + 2;
                }
                None => {
                    // Either the match is cut by the end of the buffer (retry next time,
                    // it stays in the carry) or the server name is too long (skip it).
                    if buf.len() - start >= MAX_SERVER_LEN + 2 {
                        i = start;
                    } else {
                        break;
                    }
                }
            }
        }

        let keep = buf.len().min(CARRY);
        self.carry = buf[buf.len() - keep..].to_vec();
        self.offset += chunk.len() as u64;
    }

    pub fn counts(&self) -> &HashMap<String, u32> {
        &self.counts
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[derive(Default)]
pub struct TranscriptCache {
    files: HashMap<PathBuf, Counter>,
}

impl TranscriptCache {
    /// Reads whatever is new in `path` and returns its per-server call counts.
    pub fn update(&mut self, path: &Path) -> Option<&HashMap<String, u32>> {
        let len = std::fs::metadata(path).ok()?.len();
        let counter = self.files.entry(path.to_path_buf()).or_default();
        if len < counter.offset {
            *counter = Counter::default(); // truncated or replaced
        }
        if len > counter.offset {
            let mut file = File::open(path).ok()?;
            file.seek(SeekFrom::Start(counter.offset)).ok()?;
            let mut buf = vec![0u8; CHUNK];
            loop {
                let n = file.read(&mut buf).ok()?;
                if n == 0 {
                    break;
                }
                counter.feed(&buf[..n]);
            }
        }
        Some(counter.counts())
    }

    /// Forgets files that are no longer followed (closed sessions).
    pub fn retain(&mut self, keep: &[PathBuf]) {
        self.files.retain(|p, _| keep.contains(p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_in_pieces(text: &[u8], piece: usize) -> HashMap<String, u32> {
        let mut c = Counter::default();
        for part in text.chunks(piece) {
            c.feed(part);
        }
        c.counts().clone()
    }

    #[test]
    fn counts_tool_calls_per_server() {
        let text = br#"{"type":"tool_use","name":"mcp__fish-audio__text_to_speech"}
{"type":"tool_use","name":"mcp__fish-audio__get_voice"}
{"type":"tool_use","name":"mcp__plugin_pdf-viewer_pdf__display_pdf"}
{"type":"tool_use","name":"Bash"}"#;
        let counts = count_in_pieces(text, text.len());
        assert_eq!(counts.get("fish-audio"), Some(&2));
        assert_eq!(counts.get("plugin_pdf-viewer_pdf"), Some(&1));
        assert_eq!(counts.len(), 2);
    }

    #[test]
    fn ignores_escaped_mentions_inside_text() {
        let text = br#"{"text":"the tool \"name\":\"mcp__blender__look\" is listed"}"#;
        assert!(count_in_pieces(text, text.len()).is_empty());
    }

    #[test]
    fn same_result_for_any_chunk_size() {
        let line = br#"{"name":"mcp__obsidian-brain__read_file"}"#;
        let mut text = Vec::new();
        for _ in 0..40 {
            text.extend_from_slice(line);
            text.push(b'\n');
        }
        for piece in [1, 3, 7, 16, 50, 1000, text.len()] {
            let counts = count_in_pieces(&text, piece);
            assert_eq!(
                counts.get("obsidian-brain"),
                Some(&40),
                "chunk size {piece}"
            );
        }
    }

    #[test]
    fn cache_reads_only_new_bytes_and_handles_truncation() {
        let dir = std::env::temp_dir().join(format!("ram-monitor-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.jsonl");
        std::fs::write(&file, b"{\"name\":\"mcp__a__x\"}\n").unwrap();
        let mut cache = TranscriptCache::default();
        assert_eq!(cache.update(&file).unwrap().get("a"), Some(&1));
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        std::io::Write::write_all(&mut f, b"{\"name\":\"mcp__a__y\"}\n").unwrap();
        assert_eq!(cache.update(&file).unwrap().get("a"), Some(&2));
        std::fs::write(&file, b"{\"name\":\"mcp__b__z\"}\n").unwrap();
        let counts = cache.update(&file).unwrap();
        assert_eq!(counts.get("b"), Some(&1));
        assert_eq!(counts.get("a"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
