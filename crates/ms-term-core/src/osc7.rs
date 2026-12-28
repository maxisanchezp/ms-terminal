#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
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
    local_host: Option<String>,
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
        Self::with_local_host(local_hostname())
    }

    /// A scanner that treats `local_host` as this machine's name: reports from
    /// any other host are ignored (see [`host_is_local`]).
    pub fn with_local_host(local_host: String) -> Self {
        Self::with_host_filter(Some(local_host))
    }

    /// On a dedicated SSH PTY, the connection determines where paths apply.
    /// The shell's reported hostname can differ from the configured SSH alias.
    pub(crate) fn remote() -> Self {
        Self::with_host_filter(None)
    }

    fn with_host_filter(local_host: Option<String>) -> Self {
        Self {
            local_host,
            state: State::Ground,
            buf: Vec::new(),
            overflow: false,
        }
    }

    pub fn scan(&mut self, bytes: &[u8]) -> Vec<PathBuf> {
        self.scan_raw(bytes)
            .iter()
            .filter_map(|path| local_file_path(path))
            .collect()
    }

    /// Paths on the other machine of a session, as the bytes it sent: they
    /// follow its rules, not this system's.
    pub(crate) fn scan_remote(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut found = self.scan_raw(bytes);
        found.retain(|path| path.starts_with(b"/"));
        found
    }

    fn scan_raw(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        for &b in bytes {
            self.step(b, &mut found);
        }
        found
    }

    fn step(&mut self, b: u8, found: &mut Vec<Vec<u8>>) {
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

    fn finish(&mut self, found: &mut Vec<Vec<u8>>) {
        self.state = State::Ground;
        if !self.overflow
            && let Some(path) = parse_payload(&self.buf, self.local_host.as_deref())
        {
            found.push(path);
        }
        self.buf.clear();
        self.overflow = false;
    }
}

/// This machine's hostname, or "" if it cannot be read.
#[cfg(unix)]
pub fn local_hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is valid for `buf.len()` bytes; the last byte is never
    // written, so the result is NUL-terminated even if the name was truncated.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) } == 0;
    if ok {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        if let Ok(name) = std::str::from_utf8(&buf[..end])
            && !name.is_empty()
        {
            return name.to_string();
        }
    }
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

#[cfg(windows)]
pub fn local_hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// Whether an OSC 7 `host` names this machine: empty, `localhost`, or the
/// local hostname. Compared case-insensitively; the short form (before the
/// first `.`) of either side may stand for the other (`me` vs `me.lan`).
/// An IP-literal host is never shortened.
pub fn host_is_local(host: &str, local_host: &str) -> bool {
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if local_host.is_empty() {
        return false;
    }
    if host.eq_ignore_ascii_case(local_host) {
        return true;
    }
    let looks_like_ip =
        |h: &str| h.contains(':') || h.chars().all(|c| c.is_ascii_digit() || c == '.');
    if looks_like_ip(host) || looks_like_ip(local_host) {
        return false;
    }
    let short = |h: &str| h.split('.').next().unwrap_or(h).to_ascii_lowercase();
    short(host) == short(local_host)
}

fn parse_payload(payload: &[u8], local_host: Option<&str>) -> Option<Vec<u8>> {
    let rest = payload.strip_prefix(b"file://")?;
    let slash = rest.iter().position(|&c| c == b'/')?;
    let host = std::str::from_utf8(&rest[..slash]).ok()?;
    if local_host.is_some_and(|local_host| !host_is_local(host, local_host)) {
        return None;
    }
    let decoded = percent_decode(&rest[slash..]);
    (!decoded.contains(&0)).then_some(decoded)
}

#[cfg(unix)]
fn local_file_path(bytes: &[u8]) -> Option<PathBuf> {
    Some(PathBuf::from(OsStr::from_bytes(bytes)))
}

#[cfg(windows)]
fn local_file_path(bytes: &[u8]) -> Option<PathBuf> {
    let decoded = std::str::from_utf8(bytes).ok()?;
    let path = decoded.strip_prefix('/')?;
    let drive = path.as_bytes();
    if !matches!(drive, [letter, b':', b'/', ..] if letter.is_ascii_alphabetic()) {
        return None;
    }
    Some(PathBuf::from(path))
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    fn scan(b: &[u8]) -> Vec<PathBuf> {
        Osc7Scanner::with_local_host("h".into()).scan(b)
    }

    #[test]
    fn bel_terminated() {
        assert_eq!(
            scan(b"\x1b]7;file://h/home/me\x07"),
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
        let mut s = Osc7Scanner::with_local_host("h".into());
        assert!(s.scan(b"out\x1b]7;fi").is_empty());
        assert_eq!(s.scan(b"le://h/srv\x07more"), vec![PathBuf::from("/srv")]);
    }
    #[test]
    fn split_inside_st_terminator() {
        let mut s = Osc7Scanner::with_local_host("h".into());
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
        let mut s = Osc7Scanner::with_local_host("h".into());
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

    #[test]
    fn remote_host_is_ignored_local_forms_accepted() {
        let me = || Osc7Scanner::with_local_host("me".into());
        assert!(
            me().scan(b"\x1b]7;file://otherhost/x\x07").is_empty(),
            "remote host"
        );
        assert_eq!(
            me().scan(b"\x1b]7;file:///x\x07"),
            vec![PathBuf::from("/x")]
        );
        assert_eq!(
            me().scan(b"\x1b]7;file://me/x\x07"),
            vec![PathBuf::from("/x")]
        );
        assert_eq!(
            me().scan(b"\x1b]7;file://localhost/x\x07"),
            vec![PathBuf::from("/x")]
        );
    }
    #[test]
    fn remote_osc7_does_not_poison_later_local_one() {
        let mut s = Osc7Scanner::with_local_host("me".into());
        let got = s.scan(b"\x1b]7;file://far/a\x07\x1b]7;file://me/b\x07");
        assert_eq!(got, vec![PathBuf::from("/b")]);
    }
    #[test]
    fn dedicated_ssh_accepts_the_shell_hostname_and_rejects_nul_paths() {
        let mut scanner = Osc7Scanner::remote();
        let paths = scanner.scan_remote(
            b"\x1b]7;file://otherhost/one%20two\x07\x1b]7;file://otherhost/bad%00path\x07",
        );
        assert_eq!(paths, vec![b"/one two".to_vec()]);
    }
    #[test]
    fn host_matching_rules() {
        assert!(host_is_local("", "me"));
        assert!(host_is_local("LocalHost", "me"));
        assert!(host_is_local("ME", "me"));
        assert!(host_is_local("me", "me.example.com"), "short form");
        assert!(host_is_local("me.example.com", "me"), "fqdn of local short");
        assert!(host_is_local("Me.Example.COM", "me.example.com"));
        assert!(!host_is_local("other", "me"));
        assert!(!host_is_local("mex", "me"));
        assert!(
            !host_is_local("10.0.0.1", "10"),
            "ip literals are not shortened"
        );
        assert!(
            !host_is_local("me", ""),
            "unknown local name accepts only localhost"
        );
        assert!(host_is_local("", ""));
    }
    #[test]
    fn local_hostname_is_readable() {
        // Whatever the machine is called, it matches itself.
        let name = local_hostname();
        assert!(host_is_local(&name, &name));
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn parses_local_drive_paths() {
        let mut scanner = Osc7Scanner::with_local_host("desktop".into());
        assert_eq!(
            scanner.scan(b"\x1b]7;file://localhost/C:/My%20Project\x07"),
            vec![PathBuf::from("C:/My Project")]
        );
        assert!(
            scanner
                .scan(b"\x1b]7;file://other/C:/My%20Project\x07")
                .is_empty()
        );
    }

    #[test]
    fn powershell_integration_output_with_spaces() {
        // Exactly what POWERSHELL_OSC7_SCRIPT writes for `C:\Users\Some User\My Dir`
        // on a machine named DESKTOP.
        let bytes = b"\x1b]7;file://DESKTOP/C%3A/Users/Some%20User/My%20Dir\x07";
        let got = Osc7Scanner::with_local_host("DESKTOP".into()).scan(bytes);
        assert_eq!(got, vec![PathBuf::from("C:/Users/Some User/My Dir")]);
    }
}
