//! Event-driven audio state over the native PipeWire-Pulse socket.
//!
//! Speaks a small subset of the PulseAudio native protocol (v12) directly in
//! Rust: AUTH (local uid + cookie), SET_CLIENT_NAME, GET_SERVER_INFO,
//! GET_SINK_INFO / GET_SOURCE_INFO and SUBSCRIBE for sink/source/server
//! events. No helper process (`pactl subscribe`) and no `pactl` queries are
//! spawned, so the audio widget costs practically no extra RAM/CPU.

use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use calloop::channel::Sender;

use crate::state::{AudioState, Update};

// Tagstruct type bytes.
const TAG_U32: u8 = b'L';
const TAG_STRING: u8 = b't';
const TAG_STRING_NULL: u8 = b'N';
const TAG_ARBITRARY: u8 = b'x';
const TAG_SAMPLE_SPEC: u8 = b'a';
const TAG_CHANNEL_MAP: u8 = b'm';
const TAG_CVOLUME: u8 = b'v';
const TAG_BOOLEAN_FALSE: u8 = b'0';
const TAG_BOOLEAN_TRUE: u8 = b'1';

// Native protocol commands (pulsecore/native-common.h).
const CMD_REPLY: u32 = 2;
const CMD_ERROR: u32 = 0;
const CMD_AUTH: u32 = 8;
const CMD_SET_CLIENT_NAME: u32 = 9;
const CMD_GET_SERVER_INFO: u32 = 20;
const CMD_GET_SINK_INFO: u32 = 21;
const CMD_GET_SOURCE_INFO: u32 = 23;
const CMD_SUBSCRIBE: u32 = 35;
const CMD_SUBSCRIBE_EVENT: u32 = 66;

const PROTOCOL_VERSION: u32 = 12;
const PA_VOLUME_NORM: u64 = 65536;
/// Subscribe to sink (0x1), source (0x2) and server/global (0x80) events.
const SUBSCRIPTION_MASK: u32 = 0x0083;
const COOKIE_LEN: usize = 256;

fn pulse_socket_path() -> PathBuf {
    if let Ok(server) = std::env::var("PULSE_SERVER") {
        for part in server.split_whitespace() {
            if let Some(path) = part.strip_prefix("unix:") {
                return PathBuf::from(path);
            }
            if part.starts_with('/') {
                return PathBuf::from(part);
            }
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR") {
        let p = PathBuf::from(xdg).join("pulse/native");
        if p.exists() {
            return p;
        }
    }
    PathBuf::from(format!("/run/user/{}/pulse/native", unsafe {
        libc::getuid()
    }))
}

fn read_cookie() -> [u8; COOKIE_LEN] {
    let mut cookie = [0u8; COOKIE_LEN];
    let mut candidates = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            candidates.push(PathBuf::from(xdg).join("pulse/cookie"));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(&home).join(".config/pulse/cookie"));
        candidates.push(PathBuf::from(home).join(".pulse-cookie"));
    }
    for path in candidates {
        if let Ok(bytes) = fs::read(&path) {
            let n = bytes.len().min(COOKIE_LEN);
            cookie[..n].copy_from_slice(&bytes[..n]);
            break;
        }
    }
    cookie
}

struct Packet {
    cmd: u32,
    reqid: u32,
    args: Vec<u8>,
}

struct PulseConnection {
    stream: UnixStream,
    next_req: u32,
    /// Set while a SUBSCRIBE_EVENT arrives in the middle of a query.
    saw_event: bool,
}

impl PulseConnection {
    fn connect() -> io::Result<Self> {
        let stream = UnixStream::connect(pulse_socket_path())?;
        Ok(Self {
            stream,
            next_req: 0,
            saw_event: false,
        })
    }

    fn send(&mut self, cmd: u32, reqid: u32, args: &[u8]) -> io::Result<()> {
        let len = 10usize
            .checked_add(args.len())
            .ok_or(ErrorKind::InvalidInput)?;
        if len > 4 * 1024 * 1024 {
            return Err(io::Error::new(ErrorKind::InvalidInput, "packet too large"));
        }
        let mut header = [0u8; 20];
        header[..4].copy_from_slice(&(len as u32).to_be_bytes());
        header[4..8].copy_from_slice(&[0xFF; 4]);
        let mut payload = Vec::with_capacity(len);
        payload.push(TAG_U32);
        payload.extend_from_slice(&cmd.to_be_bytes());
        payload.push(TAG_U32);
        payload.extend_from_slice(&reqid.to_be_bytes());
        payload.extend_from_slice(args);
        self.stream.write_all(&header)?;
        self.stream.write_all(&payload)?;
        Ok(())
    }

    fn read_packet(&mut self) -> io::Result<Packet> {
        let mut header = [0u8; 20];
        self.stream.read_exact(&mut header)?;
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        if len < 10 || len > 4 * 1024 * 1024 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("invalid pulse packet length {len}"),
            ));
        }
        let mut payload = vec![0u8; len];
        self.stream.read_exact(&mut payload)?;
        if payload[0] != TAG_U32 || payload[5] != TAG_U32 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "malformed pulse packet header",
            ));
        }
        Ok(Packet {
            cmd: u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]),
            reqid: u32::from_be_bytes([payload[6], payload[7], payload[8], payload[9]]),
            args: payload[10..].to_vec(),
        })
    }

    fn request(&mut self, cmd: u32, args: &[u8]) -> io::Result<Vec<u8>> {
        self.next_req = self.next_req.wrapping_add(1).max(1);
        let rid = self.next_req;
        self.send(cmd, rid, args)?;
        loop {
            let pkt = self.read_packet()?;
            if pkt.reqid == rid {
                return match pkt.cmd {
                    CMD_REPLY => Ok(pkt.args),
                    CMD_ERROR => {
                        let code = parse_error_code(&pkt.args).unwrap_or(0);
                        Err(io::Error::new(
                            ErrorKind::Other,
                            format!("pulse command {cmd} failed (error {code})"),
                        ))
                    }
                    other => Err(io::Error::new(
                        ErrorKind::InvalidData,
                        format!("unexpected pulse reply command {other}"),
                    )),
                };
            }
            if pkt.cmd == CMD_SUBSCRIBE_EVENT {
                self.saw_event = true;
            }
        }
    }

    fn handshake(&mut self) -> io::Result<()> {
        let cookie = read_cookie();
        let mut args = Vec::with_capacity(4 + 4 + 4 + COOKIE_LEN);
        args.push(TAG_U32);
        args.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
        args.push(TAG_ARBITRARY);
        args.extend_from_slice(&(COOKIE_LEN as u32).to_be_bytes());
        args.extend_from_slice(&cookie);
        self.request(CMD_AUTH, &args)?;

        let mut name = Vec::with_capacity(1 + 13);
        name.push(TAG_STRING);
        name.extend_from_slice(b"happy-shell\0");
        self.request(CMD_SET_CLIENT_NAME, &name)?;

        let mut sub = Vec::with_capacity(5);
        sub.push(TAG_U32);
        sub.extend_from_slice(&SUBSCRIPTION_MASK.to_be_bytes());
        self.request(CMD_SUBSCRIBE, &sub)?;
        Ok(())
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn byte(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }
    fn expect(&mut self, tag: u8) -> Option<()> {
        (self.byte()? == tag).then_some(())
    }
    fn u32(&mut self) -> Option<u32> {
        let s = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn tagged_u32(&mut self) -> Option<u32> {
        self.expect(TAG_U32)?;
        self.u32()
    }
    fn string(&mut self) -> Option<String> {
        match self.byte()? {
            TAG_STRING_NULL => Some(String::new()),
            TAG_STRING => {
                let rest = &self.data[self.pos..];
                let end = rest.iter().position(|&b| b == 0)?;
                let s = String::from_utf8_lossy(&rest[..end]).into_owned();
                self.pos += end + 1;
                Some(s)
            }
            _ => None,
        }
    }
    fn boolean(&mut self) -> Option<bool> {
        match self.byte()? {
            TAG_BOOLEAN_FALSE => Some(false),
            TAG_BOOLEAN_TRUE => Some(true),
            _ => None,
        }
    }
}

fn parse_error_code(args: &[u8]) -> Option<u32> {
    let mut r = Reader::new(args);
    r.tagged_u32()
}

fn parse_server_info(args: &[u8]) -> Option<(String, String)> {
    let mut r = Reader::new(args);
    for _ in 0..4 {
        r.string()?; // package, version, user, host
    }
    // Sample spec: tag + format + channels + rate.
    r.expect(TAG_SAMPLE_SPEC)?;
    r.pos += 6;
    let sink = r.string()?;
    let source = r.string()?;
    Some((sink, source))
}

/// Parse the info prefix shared by sink and source replies up to the muted
/// flag: index, name, description, sample spec, channel map, module index,
/// channel volumes, muted.
fn parse_info_volume_mute(args: &[u8]) -> Option<(u8, bool)> {
    let mut r = Reader::new(args);
    r.tagged_u32()?; // index
    r.string()?; // name
    r.string()?; // description
    r.expect(TAG_SAMPLE_SPEC)?;
    r.pos += 6;
    r.expect(TAG_CHANNEL_MAP)?;
    let map_channels = r.byte()? as usize;
    r.pos += map_channels;
    r.tagged_u32()?; // module index
    r.expect(TAG_CVOLUME)?;
    let channels = r.byte()? as usize;
    if channels == 0 {
        return None;
    }
    let mut sum = 0u64;
    for _ in 0..channels {
        sum += r.u32()? as u64;
    }
    let muted = r.boolean()?;
    let avg = sum / channels as u64;
    let percent = ((avg * 100 + PA_VOLUME_NORM / 2) / PA_VOLUME_NORM).min(255) as u8;
    Some((percent, muted))
}

fn info_args(name: &str) -> Vec<u8> {
    let mut args = Vec::with_capacity(1 + 4 + 1 + name.len() + 1);
    args.push(TAG_U32);
    args.extend_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
    if name.is_empty() {
        args.push(TAG_STRING_NULL);
    } else {
        args.push(TAG_STRING);
        args.extend_from_slice(name.as_bytes());
        args.push(0);
    }
    args
}

fn query_state(client: &mut PulseConnection) -> io::Result<AudioState> {
    let server = client.request(CMD_GET_SERVER_INFO, &[])?;
    let (sink_name, source_name) = parse_server_info(&server)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "bad server info"))?;
    let sink = client.request(CMD_GET_SINK_INFO, &info_args(&sink_name))?;
    let (sink_volume, sink_muted) = parse_info_volume_mute(&sink)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "bad sink info"))?;
    let source = client.request(CMD_GET_SOURCE_INFO, &info_args(&source_name))?;
    let source_muted = parse_info_volume_mute(&source)
        .map(|(_, muted)| muted)
        .unwrap_or(false);
    Ok(AudioState {
        sink_volume,
        sink_muted,
        source_muted,
    })
}

fn event_facility(args: &[u8]) -> Option<u32> {
    let mut r = Reader::new(args);
    let details = r.tagged_u32()?;
    Some(details & 0x000F)
}

fn run_session(tx: &Sender<Update>) -> io::Result<bool> {
    let mut client = PulseConnection::connect()?;
    client.handshake()?;
    let mut last = query_state(&mut client)?;
    if tx.send(Update::Audio(last.clone())).is_err() {
        return Ok(false);
    }
    loop {
        let pkt = client.read_packet()?;
        if pkt.cmd != CMD_SUBSCRIBE_EVENT {
            continue;
        }
        // Sink (0), source (1), server/default changes (7).
        if !matches!(event_facility(&pkt.args), Some(0 | 1 | 7)) {
            continue;
        }
        // Debounce bursts of events before refreshing.
        thread::sleep(Duration::from_millis(20));
        loop {
            client.saw_event = false;
            let state = query_state(&mut client)?;
            if state != last {
                last = state.clone();
                if tx.send(Update::Audio(state)).is_err() {
                    return Ok(false);
                }
            }
            if !client.saw_event {
                break;
            }
        }
    }
}

/// Start the native PipeWire-Pulse audio service thread.
pub fn spawn(tx: Sender<Update>) {
    let _ = thread::Builder::new().name("audio".into()).spawn(move || {
        loop {
            match run_session(&tx) {
                Ok(false) => return, // UI channel closed
                Ok(true) => {}
                Err(_) => thread::sleep(Duration::from_secs(2)),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_u32(args: &mut Vec<u8>, v: u32) {
        args.push(TAG_U32);
        args.extend_from_slice(&v.to_be_bytes());
    }
    fn push_str(args: &mut Vec<u8>, s: &str) {
        args.push(TAG_STRING);
        args.extend_from_slice(s.as_bytes());
        args.push(0);
    }
    fn info_prefix(volumes: &[u32], muted: bool) -> Vec<u8> {
        let mut a = Vec::new();
        push_u32(&mut a, 58); // index
        push_str(&mut a, "sink");
        push_str(&mut a, "Description");
        a.push(TAG_SAMPLE_SPEC);
        a.extend_from_slice(&[3, 2, 0, 0, 0xBB, 0x80]); // float32le, 2ch, 48000
        a.push(TAG_CHANNEL_MAP);
        a.push(2);
        a.extend_from_slice(&[1, 2]);
        push_u32(&mut a, 0); // module
        a.push(TAG_CVOLUME);
        a.push(volumes.len() as u8);
        for v in volumes {
            a.extend_from_slice(&v.to_be_bytes());
        }
        a.push(if muted {
            TAG_BOOLEAN_TRUE
        } else {
            TAG_BOOLEAN_FALSE
        });
        a
    }

    #[test]
    fn parses_server_info_defaults() {
        let mut a = Vec::new();
        push_str(&mut a, "PulseAudio (on PipeWire 1.6.12)");
        push_str(&mut a, "15.0.0");
        push_str(&mut a, "fernando");
        push_str(&mut a, "obotGID");
        a.push(TAG_SAMPLE_SPEC);
        a.extend_from_slice(&[3, 2, 0, 0, 0xBB, 0x80]);
        push_str(&mut a, "alsa_output.speaker");
        push_str(&mut a, "alsa_input.mic");
        a.extend_from_slice(&[TAG_U32, 0, 0, 0, 1]);
        assert_eq!(
            parse_server_info(&a),
            Some(("alsa_output.speaker".into(), "alsa_input.mic".into()))
        );
    }

    #[test]
    fn parses_channel_volumes_and_mute() {
        assert_eq!(
            parse_info_volume_mute(&info_prefix(&[65536, 65536], false)),
            Some((100, false))
        );
        assert_eq!(
            parse_info_volume_mute(&info_prefix(&[39320, 39320], false)),
            Some((60, false))
        );
        assert_eq!(
            parse_info_volume_mute(&info_prefix(&[131072, 131072], false)),
            Some((200, false))
        );
        assert_eq!(
            parse_info_volume_mute(&info_prefix(&[0, 0], true)),
            Some((0, true))
        );
        assert_eq!(
            parse_info_volume_mute(&info_prefix(&[52432, 52432], false)),
            Some((80, false))
        );
    }

    #[test]
    fn encodes_info_arguments_and_event_facility() {
        let a = info_args("sink");
        assert_eq!(&a[..5], &[TAG_U32, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(a[5], TAG_STRING);
        assert_eq!(&a[6..], b"sink\0");
        let null = info_args("");
        assert_eq!(null[5], TAG_STRING_NULL);
        // SUBSCRIBE_EVENT args: tag details tag index
        let mut ev = Vec::new();
        push_u32(&mut ev, 0x10); // sink CHANGE
        push_u32(&mut ev, 58);
        assert_eq!(event_facility(&ev), Some(0));
        let mut ev2 = Vec::new();
        push_u32(&mut ev2, 0x17); // server CHANGE
        push_u32(&mut ev2, 0xFFFF_FFFF);
        assert_eq!(event_facility(&ev2), Some(7));
    }

    #[test]
    #[ignore]
    fn live_native_audio_queries() {
        let mut c = PulseConnection::connect().expect("connect pulse native");
        c.handshake().expect("handshake");
        let st = query_state(&mut c).expect("query");
        eprintln!("native audio state: {st:?}");
    }
}
