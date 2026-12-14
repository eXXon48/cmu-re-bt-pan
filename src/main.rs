//! bt-pand: keeps the unit online through Bluetooth tethering when Wi-Fi has no internet.

mod ws;

use bt_pan::{
    bds, parse_proc_route, Action, Inputs, Policy, BT_DEMOTED_METRIC, DNS_BT, WIFI_DEMOTED_METRIC,
};
use std::net::Ipv4Addr;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(500);
const PROBE_EVERY: Duration = Duration::from_secs(10);
const RESOLV: &str = "/tmp/resolv.conf";
/// The Wi-Fi DNS while the daemon's own is in place; tmpfs, so a reboot clears it.
const SAVED_RESOLV: &str = "/tmp/cmu-re-bt-pan/resolv.saved";
const BNEP_STATS: &str = "/sys/class/net/bnep0/statistics";

const DEVICE_ID_FILE: &str = "/tmp/cmu-re-bt-pan/device_id";

static STOP: AtomicBool = AtomicBool::new(false);
static DEVICE: AtomicU32 = AtomicU32::new(0);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn main() {
    println!("bt-pand {}", env!("CARGO_PKG_VERSION"));
    if let Some(id) = std::fs::read_to_string(DEVICE_ID_FILE)
        .ok()
        .and_then(|s| s.trim().parse().ok())
    {
        DEVICE.store(id, Ordering::Relaxed);
    }
    spawn_device_watch();
    unsafe {
        libc::signal(
            libc::SIGTERM,
            on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t,
        );
    }
    let hub = ws::Hub::bind()
        .map_err(|e| eprintln!("bt-pand: status socket: {e}"))
        .ok();
    let probes = spawn_probe();

    let start = Instant::now();
    let mut policy = Policy::resume(std::fs::read_to_string(SAVED_RESOLV).ok());
    let (mut last_bytes, mut last_status) = (None, String::new());
    while !STOP.load(Ordering::Relaxed) {
        let probe = probes.try_iter().last();
        let bytes = bnep_bytes();
        let traffic = matches!((last_bytes, bytes), (Some(a), Some(b)) if b != a);
        last_bytes = bytes;
        let inputs = read_inputs(start.elapsed().as_millis() as u64, probe);
        for a in policy.step(&inputs) {
            run(&a, device());
        }
        let status = policy.status(traffic);
        if status != last_status {
            if let Some(h) = &hub {
                h.publish(&status);
            }
            last_status = status;
        }
        std::thread::sleep(TICK);
    }
    let inputs = read_inputs(start.elapsed().as_millis() as u64, None);
    for a in policy.shutdown(&inputs) {
        if let Some(t) = run(&a, device()) {
            let _ = t.join();
        }
    }
}

/// The phone last seen connecting a service, as the stock device manager numbers it; 0 = none yet.
fn device() -> Option<u32> {
    Some(DEVICE.load(Ordering::Relaxed)).filter(|&id| id != 0)
}

/// Follows `SignalConnected_cb` on the service bus and keeps [`DEVICE`] and its tmpfs copy
/// current, so a daemon restart mid-drive still knows the phone.
fn spawn_device_watch() {
    std::thread::spawn(|| loop {
        let r = bds::watch_connected(|id| {
            if DEVICE.swap(id, Ordering::Relaxed) != id {
                println!("bt-pand: phone device id {id}");
                let _ = std::fs::create_dir_all("/tmp/cmu-re-bt-pan");
                let _ = std::fs::write(DEVICE_ID_FILE, id.to_string());
            }
        });
        if let Err(e) = r {
            eprintln!("bt-pand: bds watch: {e}");
        }
        std::thread::sleep(Duration::from_secs(5));
    });
}

fn read_inputs(now_ms: u64, probe: Option<bool>) -> Inputs {
    let routes = parse_proc_route(&std::fs::read_to_string("/proc/net/route").unwrap_or_default());
    let bnep_gw = routes.iter().find(|r| r.dev == "bnep0").map(|r| r.gw);
    Inputs {
        now_ms,
        probe,
        bnep_up: bnep_gw.is_some(),
        bnep_gw,
        routes,
        resolv: std::fs::read_to_string(RESOLV).unwrap_or_default(),
    }
}

fn bnep_bytes() -> Option<u64> {
    let n = |f: &str| -> Option<u64> {
        std::fs::read_to_string(format!("{BNEP_STATS}/{f}"))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    Some(n("rx_bytes")? + n("tx_bytes")?)
}

/// Wi-Fi internet probe on its own thread: TCP connect to 1.1.1.1:443 bound to `wlan0`.
fn spawn_probe() -> mpsc::Receiver<bool> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || loop {
        if tx.send(probe_wifi()).is_err() {
            return;
        }
        std::thread::sleep(PROBE_EVERY);
    });
    rx
}

fn probe_wifi() -> bool {
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return false;
        }
        let dev = b"wlan0\0";
        let tv = libc::timeval {
            tv_sec: 3,
            tv_usec: 0,
        };
        let addr = libc::sockaddr_in {
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: 443u16.to_be(),
            sin_addr: libc::in_addr {
                s_addr: u32::from(Ipv4Addr::new(1, 1, 1, 1)).to_be(),
            },
            sin_zero: [0; 8],
        };
        let ok = libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            dev.as_ptr().cast(),
            dev.len() as libc::socklen_t,
        ) == 0
            && libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_SNDTIMEO,
                (&tv as *const libc::timeval).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            ) == 0
            && libc::connect(
                fd,
                (&addr as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            ) == 0;
        libc::close(fd);
        ok
    }
}

/// Runs one action. A bds request runs on its own thread (the connect pauses between its two
/// commands); its handle is returned so a shutdown can wait for it.
fn run(a: &Action, device_id: Option<u32>) -> Option<std::thread::JoinHandle<()>> {
    let r = match a {
        Action::PanConnect | Action::PanDisconnect => {
            let id = device_id?;
            let connect = matches!(a, Action::PanConnect);
            return Some(std::thread::spawn(move || {
                let r = if connect {
                    bds::pan_connect(id)
                } else {
                    bds::pan_disconnect(id)
                };
                if let Err(e) = r {
                    eprintln!("bt-pand: bds: {e}");
                }
            }));
        }
        Action::SetMtu => ip(&["link", "set", "bnep0", "mtu", "1010"]),
        Action::AddBtDefault(gw) => move_default("bnep0", *gw, BT_DEMOTED_METRIC, 0),
        Action::DemoteBt(gw) => move_default("bnep0", *gw, 0, BT_DEMOTED_METRIC),
        Action::DemoteWifi(gw) => move_default("wlan0", *gw, 0, WIFI_DEMOTED_METRIC),
        Action::RestoreWifi(gw) => move_default("wlan0", *gw, WIFI_DEMOTED_METRIC, 0),
        Action::WriteResolv(s) => write_resolv(s),
        Action::FlushCache => ip(&["route", "flush", "cache"]),
    };
    if let Err(e) = r {
        eprintln!("bt-pand: {a:?}: {e}");
    }
    None
}

/// Puts the `dev` default route via `gw` at metric `to` and removes the one at `from`.
/// Both commands always run: either route may be missing (DHCP, the Wi-Fi setup), and a missing
/// one is only logged. The policy orders actions so two devices never hold metric 0 at once,
/// so `replace` cannot hit the other device's route.
fn move_default(dev: &str, gw: Ipv4Addr, from: u32, to: u32) -> std::io::Result<()> {
    let (gw, from, to) = (gw.to_string(), from.to_string(), to.to_string());
    let put = ip(&[
        "route", "replace", "default", "via", &gw, "dev", dev, "metric", &to,
    ]);
    let _ = ip(&[
        "route", "del", "default", "via", &gw, "dev", dev, "metric", &from,
    ]);
    put
}

fn ip(args: &[&str]) -> std::io::Result<()> {
    let st = Command::new("/bin/ip").args(args).status()?;
    if st.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "ip {} failed: {st}",
            args.join(" ")
        )))
    }
}

/// Writes `/tmp/resolv.conf`. Before the daemon's own DNS goes in, the Wi-Fi one is kept in
/// [`SAVED_RESOLV`] so a restart after a crash can put it back; any other write drops the copy.
fn write_resolv(s: &str) -> std::io::Result<()> {
    if s == DNS_BT {
        let cur = std::fs::read_to_string(RESOLV).unwrap_or_default();
        if !cur.is_empty() && cur != DNS_BT {
            let _ = std::fs::create_dir_all("/tmp/cmu-re-bt-pan");
            std::fs::write(SAVED_RESOLV, cur)?;
        }
    } else {
        let _ = std::fs::remove_file(SAVED_RESOLV);
    }
    let tmp = format!("{RESOLV}.bt-pand");
    std::fs::write(&tmp, s)?;
    std::fs::rename(&tmp, RESOLV)
}
