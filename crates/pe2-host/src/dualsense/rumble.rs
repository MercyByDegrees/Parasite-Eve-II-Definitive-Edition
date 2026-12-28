//! Motor-only reports. The reader never waits on a write, and the launcher
//! opens no output handle unless Test Vibration is explicitly requested.
use super::{crc, hid::Hid};
use std::{
    fmt,
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Testing,
    Sent,
    Failed(OutputError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputError {
    Open(u32),
    DeviceChanged,
    Size(usize),
    Write(u32),
    Incomplete(usize, usize),
}

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(code) => write!(f, "HID open error {code}"),
            Self::DeviceChanged => f.write_str("Controller changed"),
            Self::Size(size) => write!(f, "Unsupported HID size ({size} bytes)"),
            Self::Write(code) => write!(f, "HID write error {code}"),
            Self::Incomplete(n, size) => write!(f, "Incomplete HID write ({n}/{size} bytes)"),
        }
    }
}

// Windows reports the largest output across all report IDs. For Bluetooth,
// only the first 78 bytes belong to report 0x31, including its own CRC.
fn send_report(
    bt: bool, size: usize, packet: &[u8; 78],
    write: impl FnOnce(&mut [u8]) -> Result<usize, u32>,
) -> Result<(), OutputError> {
    let supported = if bt { 78..=1024 } else { 48..=64 };
    if !supported.contains(&size) {
        return Err(OutputError::Size(size));
    }
    let mut buffer = [0u8; 1024];
    let payload = if bt { packet.len() } else { size };
    buffer[..payload].copy_from_slice(&packet[..payload]);
    let n = write(&mut buffer[..size]).map_err(OutputError::Write)?;
    // Some stacks count only the actual report, excluding the padding.
    if n != size && n != payload {
        return Err(OutputError::Incomplete(n, size));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Request {
    Idle,
    Game(u32, Instant),
    Test(Instant),
    Close,
}

impl Request {
    fn motors(self, now: Instant) -> u32 {
        match self {
            Self::Game(value, at) if now.duration_since(at) < Duration::from_millis(250) => value,
            Self::Test(at) => match now.duration_since(at).as_millis() {
                0..220 => 0xb000,
                360..580 => 1,
                _ => 0,
            },
            _ => 0,
        }
    }
    fn expired(self, now: Instant) -> bool {
        match self {
            Self::Test(at) => now.duration_since(at) >= Duration::from_millis(580),
            Self::Game(_, _) => self.motors(now) == 0,
            _ => false,
        }
    }
}

struct State {
    request: Request,
    status: Status,
}
type Shared = Arc<(Mutex<State>, Condvar)>;
struct Connection {
    shared: Shared,
    done: mpsc::Receiver<()>,
}
static CONNECTION: Mutex<Option<Connection>> = Mutex::new(None);

fn with_state(update: impl FnOnce(&mut State)) {
    let link = CONNECTION.lock().unwrap();
    let Some(link) = link.as_ref() else { return };
    let (state, wake) = &*link.shared;
    let mut state = state.lock().unwrap();
    update(&mut state);
    wake.notify_one();
}

pub fn status() -> Status {
    let link = CONNECTION.lock().unwrap();
    link.as_ref().map_or(Status::Ready, |c| c.shared.0.lock().unwrap().status)
}

pub fn test() {
    with_state(|s| {
        s.status = Status::Testing;
        s.request = Request::Test(Instant::now());
    });
}

pub fn cancel_test() {
    with_state(|s| {
        if matches!(s.request, Request::Test(_)) {
            s.request = Request::Idle;
            s.status = Status::Ready;
        }
    });
}

pub fn game(value: u32) {
    with_state(|s| {
        // Game frames keep refreshing the motors while Option is open.
        if matches!(s.request, Request::Test(_)) { return; }
        s.request = if value == 0 { Request::Idle } else { Request::Game(value, Instant::now()) };
    });
}

pub(super) fn connect(path: &str, bt: bool, product: u16) {
    let path = path.to_owned();
    let shared = Arc::new((Mutex::new(State { request: Request::Idle, status: Status::Ready }), Condvar::new()));
    let state = shared.clone();
    let (tx, done) = mpsc::channel();
    let result = thread::Builder::new().name("dualsense-motors".into()).spawn(move || {
        let mut device = None;
        let mut sequence = 0;
        drive(&state, |value| {
            if device.is_none() {
                let d = Hid::output(&path).map_err(OutputError::Open)?;
                if d.ids != (0x054c, product) || d.caps.UsagePage != 1 || !matches!(d.caps.Usage, 4 | 5) {
                    return Err(OutputError::DeviceChanged);
                }
                eprintln!("pe2: DualSense motors: {product:04x}, Bluetooth={bt}, output={} bytes",
                    d.caps.OutputReportByteLength);
                device = Some(d);
            }
            let d = device.as_mut().unwrap();
            let size = usize::from(d.caps.OutputReportByteLength);
            let packet = report(bt, product == 0x0df2, sequence, value);
            sequence = sequence.wrapping_add(1);
            let result = send_report(bt, size, &packet, |buf| d.write(buf));
            if result.is_err() {
                device = None;
            }
            result
        });
        let _ = tx.send(());
    });
    if let Err(e) = result {
        eprintln!("pe2: DualSense output thread unavailable: {e}");
        return;
    }
    *CONNECTION.lock().unwrap() = Some(Connection { shared, done });
}

pub fn shutdown() {
    let link = CONNECTION.lock().unwrap().take();
    if let Some(link) = link {
        link.shared.0.lock().unwrap().request = Request::Close;
        link.shared.1.notify_one();
        let _ = link.done.recv_timeout(Duration::from_millis(350));
    }
}

// Single latest request rather than a queue of old effects after a slow HID write.
fn drive(shared: &Shared, mut send: impl FnMut(u32) -> Result<(), OutputError>) {
    let (state, wake) = &**shared;
    let mut last = 0;
    let mut retry = None;
    let mut announced = false;
    loop {
        let mut s = state.lock().unwrap();
        let now = Instant::now();
        let value = s.request.motors(now);
        let closing = matches!(s.request, Request::Close);
        if value != last
            && (value == 0 || matches!(s.request, Request::Test(_)) || retry.is_none_or(|when| now >= when))
        {
            drop(s);
            match send(value) {
                Ok(()) => {
                    if !announced && value != 0 {
                        eprintln!("pe2: DualSense rumble: first motor command sent");
                        announced = true;
                    }
                    last = value;
                    retry = None;
                }
                Err(e) => {
                    // A timed-out start might still have reached the device.
                    eprintln!("pe2: DualSense rumble write failed: {e}");
                    for _ in 0..2 {
                        if send(0).is_ok() {
                            break;
                        }
                    }
                    last = 0;
                    retry = Some(Instant::now() + Duration::from_secs(1));
                    let mut s = state.lock().unwrap();
                    if matches!(s.request, Request::Test(_)) {
                        s.request = Request::Idle;
                    }
                    s.status = Status::Failed(e);
                }
            }
            continue;
        }
        if closing {
            return;
        }
        if s.request.expired(now) {
            if matches!(s.request, Request::Test(_)) {
                s.status = Status::Sent;
            }
            s.request = Request::Idle;
        }
        if matches!(s.request, Request::Idle) {
            drop(wake.wait(s).unwrap());
        } else {
            drop(wake.wait_timeout(s, Duration::from_millis(5)).unwrap());
        }
    }
}

// Only select compatible vibration. Leave the lightbar, player LEDs, adaptive
// triggers, microphone and volume flags clear. Edge supports the newer mode.
fn report(bt: bool, edge: bool, seq: u8, value: u32) -> [u8; 78] {
    let mut bytes = [0; 78];
    let offset = if bt {
        bytes[..3].copy_from_slice(&[0x31, seq << 4, 0x10]);
        3
    } else {
        bytes[0] = 0x02;
        1
    };
    bytes[offset] = if edge { 0x02 } else { 0x03 };
    if edge {
        bytes[offset + 38] = 0x04;
    }
    bytes[offset + 2] = if value & 1 != 0 { 255 } else { 0 };
    bytes[offset + 3] = (value >> 8) as u8;
    if bt {
        let check = crc::crc(0xa2, &bytes[..74]);
        bytes[74..].copy_from_slice(&check.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_reports_only_enable_motors() {
        let bt = report(true, true, 0x12, 0x8001);
        assert_eq!(&bt[..7], &[0x31, 0x20, 0x10, 2, 0, 255, 128]);
        assert_eq!(bt[41], 4);
        // Independent CRC fixture including the Bluetooth output header.
        assert_eq!(&bt[74..], &0xf03c4363u32.to_le_bytes());
        let usb = report(false, false, 0, 0xff01);
        assert_eq!(&usb[..5], &[2, 3, 0, 255, 255]);
        for bt in [false, true] {
            for edge in [false, true] {
                let base = if bt { 3 } else { 1 };
                let stop = report(bt, edge, 0, 0);
                let data = &stop[base..if bt { 74 } else { 64 }];
                assert_eq!(data[0], if edge { 2 } else { 3 });
                for (i, &v) in data.iter().enumerate().skip(1) {
                    assert_eq!(v, if edge && i == 38 { 4 } else { 0 });
                }
                assert_eq!(&report(bt, edge, 0, 1)[base + 2..base + 4], &[255, 0]);
                assert_eq!(&report(bt, edge, 0, 0x4400)[base + 2..base + 4], &[0, 68]);
            }
        }
    }

    #[test]
    fn edge_bluetooth_accepts_padded_and_unpadded_completions() {
        for value in [0xb000, 0, 1, 0] {
            let packet = report(true, true, 2, value);
            for (size, written) in [(78, 78), (547, 547), (547, 78)] {
                let mut called = false;
                send_report(true, size, &packet, |buf| {
                    called = true;
                    assert_eq!(buf.len(), size);
                    assert_eq!(&buf[..78], &packet);
                    assert!(buf[78..].iter().all(|&b| b == 0));
                    assert_eq!(&buf[74..78], &crc::crc(0xa2, &buf[..74]).to_le_bytes());
                    Ok(written)
                }).unwrap();
                assert!(called);
            }
        }
    }

    #[test]
    fn reject_bad_sizes_and_report_partial_writes_or_windows_errors() {
        let packet = report(true, true, 0, 1);
        for (bt, size) in [(true, 77), (true, 1025), (false, 47), (false, 547)] {
            assert_eq!(send_report(bt, size, &packet, |_| panic!("unexpected write")), Err(OutputError::Size(size)));
        }
        for n in [0, 77, 79, 546] {
            assert_eq!(send_report(true, 547, &packet, |_| Ok(n)), Err(OutputError::Incomplete(n, 547)));
        }
        assert_eq!(send_report(true, 547, &packet, |_| Err(5)), Err(OutputError::Write(5)));
        let usb = report(false, true, 0, 1);
        for size in [48, 64] {
            send_report(false, size, &usb, |buf| {
                assert_eq!(buf, &usb[..size]);
                Ok(size)
            }).unwrap();
        }
    }

    fn simulate(request: Request, fail: bool) -> (Shared, mpsc::Receiver<u32>, thread::JoinHandle<()>) {
        let state = Arc::new((Mutex::new(State { request, status: Status::Testing }), Condvar::new()));
        let (tx, rx) = mpsc::channel();
        let shared = state.clone();
        let worker = thread::spawn(move || {
            drive(&shared, |v| {
                tx.send(v).unwrap();
                if v != 0 && fail { Err(OutputError::Write(5)) } else { Ok(()) }
            })
        });
        (state, rx, worker)
    }
    fn set(shared: &Shared, request: Request) {
        shared.0.lock().unwrap().request = request;
        shared.1.notify_one();
    }
    fn read(rx: &mpsc::Receiver<u32>) -> u32 {
        rx.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    #[test]
    fn two_pulses_stop_and_return_to_idle() {
        let (state, rx, handle) = simulate(Request::Test(Instant::now()), false);
        for value in [0xb000, 0, 1, 0] {
            assert_eq!(read(&rx), value);
        }
        let until = Instant::now() + Duration::from_secs(1);
        while state.0.lock().unwrap().status == Status::Testing && Instant::now() < until {
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(state.0.lock().unwrap().status, Status::Sent);
        set(&state, Request::Close);
        handle.join().unwrap();
    }
    #[test]
    fn stale_game_requests_cancel_and_exit_all_stop_motors() {
        let (state, rx, handle) = simulate(Request::Idle, false);
        assert!(rx.recv_timeout(Duration::from_millis(10)).is_err());
        set(&state, Request::Game(0x4001, Instant::now()));
        assert_eq!(read(&rx), 0x4001);
        assert_eq!(read(&rx), 0);
        set(&state, Request::Test(Instant::now()));
        assert_eq!(read(&rx), 0xb000);
        set(&state, Request::Idle);
        assert_eq!(read(&rx), 0);
        set(&state, Request::Game(1, Instant::now()));
        assert_eq!(read(&rx), 1);
        set(&state, Request::Close);
        assert_eq!(read(&rx), 0);
        handle.join().unwrap();
    }
    #[test]
    fn output_error_still_attempts_stop_and_reports_failure() {
        let (state, rx, handle) = simulate(Request::Test(Instant::now()), true);
        assert_eq!(read(&rx), 0xb000);
        assert_eq!(read(&rx), 0);
        set(&state, Request::Close);
        handle.join().unwrap();
        assert_eq!(state.0.lock().unwrap().status, Status::Failed(OutputError::Write(5)));
    }
}
