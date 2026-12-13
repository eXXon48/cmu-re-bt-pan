//! bt-pand: keeps the unit online through Bluetooth tethering when Wi-Fi has no internet.

mod ws;

use bt_pan::{bds, parse_proc_route, Action, Inputs, Policy};
use std::net::Ipv4Addr;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(500);
const PROBE_EVERY: Duration = Duration::from_secs(10);
const RESOLV: &str = "/tmp/resolv.conf";
const BNEP_STATS: &str = "/sys/class/net/bnep0/statistics";

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn main() {
    println!("bt-pand {}", env!("CARGO_PKG_VERSION"));
    let device_id = device_id_arg();
    if device_id.is_none() {
        eprintln!("bt-pand: no --device-id given, PAN connect requests are disabled");
    }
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
    let mut policy = Policy::new();
    let (mut last_bytes, mut last_status) = (None, String::new());
    while !STOP.load(Ordering::Relaxed) {
        let probe = probes.try_iter().last();
        let bytes = bnep_bytes();
        let traffic = matches!((last_bytes, bytes), (Some(a), Some(b)) if b != a);
        last_bytes = bytes;
        let inputs = read_inputs(start.elapsed().as_millis() as u64, probe);
        for a in policy.step(&inputs) {
            run(&a, device_id);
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
        run(&a, device_id);
    }
}

/// `--device-id N`: the Bluetooth device id of the phone, as the stock device manager numbers it.
fn device_id_arg() -> Option<u32> {
    let args: Vec<String> = std::env::args().collect();
    let i = args.iter().position(|a| a == "--device-id")?;
    args.get(i + 1)?.parse().ok()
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

fn run(a: &Action, device_id: Option<u32>) {
    let r = match a {
        Action::PanConnect | Action::PanDisconnect => {
            let Some(id) = device_id else { return };
            let connect = matches!(a, Action::PanConnect);
            // the connect pauses between its two commands; keep the tick loop running
            std::thread::spawn(move || {
                let r = if connect {
                    bds::pan_connect(id)
                } else {
                    bds::pan_disconnect(id)
                };
                if let Err(e) = r {
                    eprintln!("bt-pand: bds: {e}");
                }
            });
            return;
        }
        Action::SetMtu => ip(&["link", "set", "bnep0", "mtu", "1010"]),
        Action::AddBtDefault(gw) => ip(&[
            "route",
            "replace",
            "default",
            "via",
            &gw.to_string(),
            "dev",
            "bnep0",
            "metric",
            "0",
        ]),
        Action::DelBtDefault => ip(&["route", "del", "default", "dev", "bnep0"]),
        Action::DemoteWifi(gw) => {
            let gw = gw.to_string();
            ip(&[
                "route", "del", "default", "via", &gw, "dev", "wlan0", "metric", "0",
            ])
            .and(ip(&[
                "route", "replace", "default", "via", &gw, "dev", "wlan0", "metric", "50",
            ]))
        }
        Action::RestoreWifi(gw) => {
            let gw = gw.to_string();
            ip(&[
                "route", "replace", "default", "via", &gw, "dev", "wlan0", "metric", "0",
            ])
            .and(ip(&[
                "route", "del", "default", "via", &gw, "dev", "wlan0", "metric", "50",
            ]))
        }
        Action::WriteResolv(s) => write_resolv(s),
        Action::FlushCache => ip(&["route", "flush", "cache"]),
    };
    if let Err(e) = r {
        eprintln!("bt-pand: {a:?}: {e}");
    }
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

fn write_resolv(s: &str) -> std::io::Result<()> {
    let tmp = format!("{RESOLV}.bt-pand");
    std::fs::write(&tmp, s)?;
    std::fs::rename(&tmp, RESOLV)
}
