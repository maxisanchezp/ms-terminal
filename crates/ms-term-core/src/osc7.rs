use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// Maximum payload length (bytes after `7;`) that is still parsed.
const MAX_PAYLOAD: usize = 4096;
const BEL: u8 = 0x07;
const ESC: u8 = 0x1b;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    OscStart,
    Seven,
    Collecting,
    CollectingEsc,
}

/// Observes a PTY byte stream for OSC 7 (`ESC ] 7 ; file://host/path ST`)
/// working-directory reports. It never consumes bytes; the emulator still
/// receives all of them. State persists across `scan` calls.
pub struct Osc7Scanner {
    state: State,
    buf: Vec<u8>,
    overflow: bool,
}

impl Default for Osc7Scanner {
    fn default() -> Self {
        Self::new()
    }
}

impl Osc7Scanner {
    pub fn new() -> Self {
        Self {
            state: State::Ground,
            buf: Vec::new(),
            overflow: false,
        }
    }

    pub fn scan(&mut self, bytes: &[u8]) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for &b in bytes {
            self.step(b, &mut found);
        }
        found
    }

    fn step(&mut self, b: u8, found: &mut Vec<PathBuf>) {
        match self.state {
            State::Ground => {
                if b == ESC {
                    self.state = State::Esc;
                }
            }
            State::Esc => {
                self.state = match b {
                    b']' => State::OscStart,
                    ESC => State::Esc,
                    _ => State::Ground,
                };
            }
            State::OscStart => {
                self.state = match b {
                    b'7' => State::Seven,
                    ESC => State::Esc,
                    _ => State::Ground,
                };
            }
            State::Seven => {
                self.state = match b {
                    b';' => {
                        self.buf.clear();
                        self.overflow = false;
                        State::Collecting
                    }
                    ESC => State::Esc,
                    _ => State::Ground,
                };
            }
            State::Collecting => match b {
                BEL => self.finish(found),
                ESC => self.state = State::CollectingEsc,
                CAN | SUB => self.state = State::Ground,
                _ => self.push(b),
            },
            State::CollectingEsc => match b {
                b'\\' => self.finish(found),
                CAN | SUB => self.state = State::Ground,
                _ => {
                    // Not a terminator: the ESC is payload, keep collecting.
                    self.push(ESC);
                    self.state = State::Collecting;
                    self.step(b, found);
                }
            },
        }
    }

    fn push(&mut self, b: u8) {
        if self.overflow {
            return;
        }
        if self.buf.len() >= MAX_PAYLOAD {
            self.overflow = true;
            self.buf.clear();
        } else {
            self.buf.push(b);
        }
    }

    fn finish(&mut self, found: &mut Vec<PathBuf>) {
        self.state = State::Ground;
        if !self.overflow
            && let Some(path) = parse_payload(&self.buf)
        {
            found.push(path);
        }
        self.buf.clear();
        self.overflow = false;
    }
}

fn parse_payload(payload: &[u8]) -> Option<PathBuf> {
    let rest = payload.strip_prefix(b"file://")?;
    let slash = rest.iter().position(|&c| c == b'/')?;
    let decoded = percent_decode(&rest[slash..]);
    if decoded.is_empty() {
        return None;
    }
    Some(PathBuf::from(OsStr::from_bytes(&decoded)))
}

fn percent_decode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%'
            && i + 2 < input.len()
            && let (Some(h), Some(l)) = (hex(input[i + 1]), hex(input[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
        } else {
            out.push(input[i]);
            i += 1;
        }
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    fn scan(b: &[u8]) -> Vec<PathBuf> {
        Osc7Scanner::new().scan(b)
    }

    #[test]
    fn bel_terminated() {
        assert_eq!(
            scan(b"\x1b]7;file://box/home/me\x07"),
            vec![PathBuf::from("/home/me")]
        );
    }
    #[test]
    fn st_terminated() {
        assert_eq!(
            scan(b"\x1b]7;file:///tmp\x1b\\"),
            vec![PathBuf::from("/tmp")]
        );
    }
    #[test]
    fn percent_decoded() {
        assert_eq!(
            scan(b"\x1b]7;file://h/home/me/My%20Project\x07"),
            vec![PathBuf::from("/home/me/My Project")]
        );
    }
    #[test]
    fn percent_decoding_preserves_non_utf8_bytes() {
        let got = scan(b"\x1b]7;file://h/a%FFb\x07");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].as_os_str().as_bytes(), b"/a\xffb");
    }
    #[test]
    fn malformed_percent_kept_literal() {
        assert_eq!(
            scan(b"\x1b]7;file://h/a%zz%4\x07"),
            vec![PathBuf::from("/a%zz%4")]
        );
    }
    #[test]
    fn split_across_chunks() {
        let mut s = Osc7Scanner::new();
        assert!(s.scan(b"out\x1b]7;fi").is_empty());
        assert_eq!(s.scan(b"le://h/srv\x07more"), vec![PathBuf::from("/srv")]);
    }
    #[test]
    fn split_inside_st_terminator() {
        let mut s = Osc7Scanner::new();
        assert!(s.scan(b"\x1b]7;file://h/srv\x1b").is_empty());
        assert_eq!(s.scan(b"\\"), vec![PathBuf::from("/srv")]);
    }
    #[test]
    fn other_osc_ignored() {
        assert!(scan(b"\x1b]0;title\x07").is_empty());
    }
    #[test]
    fn non_file_scheme_ignored() {
        assert!(scan(b"\x1b]7;http://h/x\x07").is_empty());
    }
    #[test]
    fn empty_path_ignored() {
        assert!(scan(b"\x1b]7;file://host\x07").is_empty());
        assert!(scan(b"\x1b]7;\x07").is_empty());
    }
    #[test]
    fn can_and_sub_abort_sequence() {
        assert!(scan(b"\x1b]7;file://h/a\x18b\x07").is_empty());
        assert!(scan(b"\x1b]7;file://h/a\x1ab\x07").is_empty());
    }
    #[test]
    fn unexpected_byte_does_not_abort() {
        let got = scan(b"\x1b]7;file://h/a\x1bxb\x07");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].as_os_str().as_bytes(), b"/a\x1bxb");
    }
    #[test]
    fn oversized_payload_dropped() {
        let mut v = b"\x1b]7;file://h/".to_vec();
        v.extend(std::iter::repeat_n(b'a', 5000));
        v.push(7);
        assert!(scan(&v).is_empty());
    }
    #[test]
    fn scanner_recovers_after_oversized_payload() {
        let mut s = Osc7Scanner::new();
        let mut v = b"\x1b]7;file://h/".to_vec();
        v.extend(std::iter::repeat_n(b'a', 5000));
        v.push(7);
        v.extend_from_slice(b"\x1b]7;file://h/ok\x07");
        assert_eq!(s.scan(&v), vec![PathBuf::from("/ok")]);
    }
    #[test]
    fn payload_at_cap_is_accepted() {
        let mut v = b"\x1b]7;file://h/".to_vec();
        v.extend(std::iter::repeat_n(b'a', 4096 - "file://h/".len()));
        v.push(7);
        assert_eq!(scan(&v).len(), 1);
    }
    #[test]
    fn two_sequences_in_one_chunk() {
        assert_eq!(
            scan(b"\x1b]7;file://h/a\x07x\x1b]7;file://h/b\x07"),
            vec![Path::new("/a").to_path_buf(), Path::new("/b").to_path_buf()]
        );
    }
}
