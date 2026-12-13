//! bt-pan: internet over the phone's Bluetooth tethering (PAN) when Wi-Fi has none.
//!
//! All decisions live here as plain code without IO: [`Policy::step`] turns what the daemon
//! observed in one tick into the actions it has to run.

pub mod bds;

use std::net::Ipv4Addr;

/// DNS used while Bluetooth is the uplink.
pub const DNS_BT: &str = "nameserver 1.1.1.1\n";
/// Wi-Fi default route metric while Bluetooth is the uplink. The route stays, so the Wi-Fi probe
/// (bound to `wlan0`) still has a way out and the gateway is at hand for the restore.
pub const WIFI_DEMOTED_METRIC: u32 = 50;
/// `bnep0` default route metric while Wi-Fi is the uplink. The route is never deleted: it is how
/// the daemon sees that PAN is up and which gateway the phone gave.
pub const BT_DEMOTED_METRIC: u32 = 60;
/// Failed Wi-Fi probes in a row before Bluetooth is wanted.
const FAILS_TO_BT: u32 = 2;
/// Good Wi-Fi probes in a row before going back to Wi-Fi.
const OKS_TO_WIFI: u32 = 3;
/// Pause after each PAN connect attempt; the last value repeats.
const BACKOFF_MS: [u64; 5] = [5_000, 10_000, 20_000, 40_000, 60_000];

const WIFI: &str = "wlan0";
const BT: &str = "bnep0";

/// A default route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub dev: String,
    pub gw: Ipv4Addr,
    pub metric: u32,
}

/// What the daemon saw in one tick.
#[derive(Debug, Clone)]
pub struct Inputs {
    pub now_ms: u64,
    /// Result of a Wi-Fi probe that finished since the last tick.
    pub probe: Option<bool>,
    /// `bnep0` exists and has an IPv4 address.
    pub bnep_up: bool,
    /// Gateway of the `bnep0` default route, when there is one.
    pub bnep_gw: Option<Ipv4Addr>,
    /// Default routes.
    pub routes: Vec<Route>,
    /// Content of `/tmp/resolv.conf`.
    pub resolv: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    PanConnect,
    PanDisconnect,
    /// Set the `bnep0` MTU to 1010 (`bds` drops outgoing frames over 1024 bytes).
    SetMtu,
    /// Make `default via <gw> dev bnep0 metric 0` the route.
    AddBtDefault(Ipv4Addr),
    /// Move the `bnep0` default route via `<gw>` from metric 0 to [`BT_DEMOTED_METRIC`].
    DemoteBt(Ipv4Addr),
    /// Move the `wlan0` default route via `<gw>` from metric 0 to [`WIFI_DEMOTED_METRIC`].
    DemoteWifi(Ipv4Addr),
    /// Move the `wlan0` default route via `<gw>` back to metric 0.
    RestoreWifi(Ipv4Addr),
    WriteResolv(String),
    FlushCache,
}

#[derive(Debug, Default)]
pub struct Policy {
    started: bool,
    fails: u32,
    oks: u32,
    want_bt: bool,
    /// Routing and DNS currently point at Bluetooth.
    active: bool,
    bt_gw: Option<Ipv4Addr>,
    wifi_gw: Option<Ipv4Addr>,
    saved_resolv: Option<String>,
    next_try_ms: u64,
    backoff: usize,
}

impl Policy {
    pub fn new() -> Self {
        Self::default()
    }

    /// A policy after a restart: `saved_resolv` is the Wi-Fi DNS kept by the previous run, if any.
    pub fn resume(saved_resolv: Option<String>) -> Self {
        Policy {
            saved_resolv,
            ..Self::default()
        }
    }

    pub fn step(&mut self, i: &Inputs) -> Vec<Action> {
        let mut a = Vec::new();
        if !self.started {
            self.started = true;
            self.clean_leftovers(i, &mut a);
        }
        self.bt_gw = if i.bnep_up {
            i.bnep_gw.or(self.bt_gw)
        } else {
            None
        };
        match i.probe {
            Some(true) => (self.oks, self.fails) = (self.oks + 1, 0),
            Some(false) => (self.oks, self.fails) = (0, self.fails + 1),
            None => {}
        }

        if !self.want_bt && self.fails >= FAILS_TO_BT {
            self.want_bt = true;
            self.backoff = 0;
            self.next_try_ms = i.now_ms;
        } else if self.want_bt && self.oks >= OKS_TO_WIFI {
            self.want_bt = false;
            self.restore(&mut a);
            a.push(Action::PanDisconnect);
            return a;
        }
        if !self.want_bt {
            self.release(i, &mut a);
            return a;
        }

        match (self.bt_gw, self.active) {
            (Some(gw), false) => self.take_over(gw, i, &mut a),
            (Some(gw), true) => self.keep(gw, i, &mut a),
            (None, active) => {
                if active {
                    self.restore(&mut a);
                    self.backoff = 0;
                    self.next_try_ms = i.now_ms + BACKOFF_MS[0];
                }
                if i.now_ms >= self.next_try_ms {
                    a.push(Action::PanConnect);
                    self.next_try_ms = i.now_ms + BACKOFF_MS[self.backoff];
                    self.backoff = (self.backoff + 1).min(BACKOFF_MS.len() - 1);
                }
            }
        }
        a
    }

    /// Actions for a clean stop: routing and DNS back to Wi-Fi, PAN off.
    pub fn shutdown(&mut self, i: &Inputs) -> Vec<Action> {
        let mut a = Vec::new();
        self.restore(&mut a);
        if self.want_bt || i.bnep_up {
            a.push(Action::PanDisconnect);
        }
        self.want_bt = false;
        a
    }

    /// The status message for the HMI.
    pub fn status(&self, traffic: bool) -> String {
        let (link, uplink) = match (self.want_bt, self.active) {
            (false, _) => ("off", "wifi"),
            (true, false) => ("connecting", "none"),
            (true, true) => ("up", "bt"),
        };
        format!(r#"{{"link":"{link}","uplink":"{uplink}","traffic":{traffic}}}"#)
    }

    /// A crash or kill left the daemon's DNS behind: put the saved Wi-Fi DNS back. Leftover
    /// routes are handled by [`Self::release`], which runs on the same first tick.
    fn clean_leftovers(&mut self, i: &Inputs, a: &mut Vec<Action>) {
        if let Some(s) = self.saved_resolv.take() {
            if i.resolv == DNS_BT {
                a.push(Action::WriteResolv(s));
            }
        }
    }

    /// Wi-Fi is the uplink: any `bnep0` default goes below `wlan0`, a demoted `wlan0` default
    /// comes back. Bluetooth first, so the two never share metric 0.
    fn release(&mut self, i: &Inputs, a: &mut Vec<Action>) {
        let n = a.len();
        for r in i
            .routes
            .iter()
            .filter(|r| r.dev == BT && r.metric < BT_DEMOTED_METRIC)
        {
            a.push(Action::DemoteBt(r.gw));
        }
        for r in i
            .routes
            .iter()
            .filter(|r| r.dev == WIFI && r.metric == WIFI_DEMOTED_METRIC)
        {
            a.push(Action::RestoreWifi(r.gw));
        }
        if a.len() > n {
            a.push(Action::FlushCache);
        }
    }

    fn take_over(&mut self, gw: Ipv4Addr, i: &Inputs, a: &mut Vec<Action>) {
        a.push(Action::SetMtu);
        // Wi-Fi first, so the two never share metric 0
        self.demote_wifi(i, a);
        a.push(Action::AddBtDefault(gw));
        self.keep_resolv(i, a);
        a.push(Action::FlushCache);
        self.active = true;
    }

    /// Bluetooth is the uplink: put back whatever the Wi-Fi setup rewrote.
    fn keep(&mut self, gw: Ipv4Addr, i: &Inputs, a: &mut Vec<Action>) {
        let mut flush = false;
        if !i.routes.iter().any(|r| r.dev == BT && r.metric == 0) {
            a.push(Action::AddBtDefault(gw));
            flush = true;
        }
        flush |= self.demote_wifi(i, a);
        self.keep_resolv(i, a);
        if flush {
            a.push(Action::FlushCache);
        }
    }

    fn demote_wifi(&mut self, i: &Inputs, a: &mut Vec<Action>) -> bool {
        let mut any = false;
        for r in i
            .routes
            .iter()
            .filter(|r| r.dev == WIFI && r.metric < WIFI_DEMOTED_METRIC)
        {
            a.push(Action::DemoteWifi(r.gw));
            self.wifi_gw = Some(r.gw);
            any = true;
        }
        any
    }

    fn keep_resolv(&mut self, i: &Inputs, a: &mut Vec<Action>) {
        if i.resolv != DNS_BT {
            self.saved_resolv = Some(i.resolv.clone());
            a.push(Action::WriteResolv(DNS_BT.into()));
        }
    }

    fn restore(&mut self, a: &mut Vec<Action>) {
        if !self.active {
            return;
        }
        self.active = false;
        if let Some(gw) = self.bt_gw {
            a.push(Action::DemoteBt(gw));
        }
        if let Some(gw) = self.wifi_gw {
            a.push(Action::RestoreWifi(gw));
        }
        if let Some(s) = self.saved_resolv.take() {
            a.push(Action::WriteResolv(s));
        }
        a.push(Action::FlushCache);
    }
}

/// Default routes from `/proc/net/route`.
pub fn parse_proc_route(s: &str) -> Vec<Route> {
    s.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 8 || f[1] != "00000000" || f[7] != "00000000" {
                return None;
            }
            let gw = u32::from_str_radix(f[2], 16).ok()?;
            Some(Route {
                dev: f[0].to_string(),
                gw: Ipv4Addr::from(gw.to_le_bytes()),
                metric: f[6].parse().ok()?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    const WGW: Ipv4Addr = Ipv4Addr::new(192, 168, 2, 1);
    const BGW: Ipv4Addr = Ipv4Addr::new(192, 168, 44, 1);
    const STOCK_DNS: &str = "nameserver 192.168.2.1\n";

    fn wifi(metric: u32) -> Route {
        Route {
            dev: "wlan0".into(),
            gw: WGW,
            metric,
        }
    }
    fn bt() -> Route {
        Route {
            dev: "bnep0".into(),
            gw: BGW,
            metric: 0,
        }
    }
    fn inp(
        now_s: u64,
        probe: Option<bool>,
        bnep_up: bool,
        routes: Vec<Route>,
        resolv: &str,
    ) -> Inputs {
        Inputs {
            now_ms: now_s * 1000,
            probe,
            bnep_up,
            bnep_gw: if bnep_up { Some(BGW) } else { None },
            routes,
            resolv: resolv.into(),
        }
    }
    /// Two failed probes at t=0: BT wanted, first PanConnect sent.
    fn wanting_bt() -> Policy {
        let mut p = Policy::new();
        p.step(&inp(0, Some(false), false, vec![wifi(0)], STOCK_DNS));
        let a = p.step(&inp(0, Some(false), false, vec![wifi(0)], STOCK_DNS));
        assert_eq!(a, vec![Action::PanConnect]);
        p
    }
    /// BT is the uplink.
    fn bt_up() -> Policy {
        let mut p = wanting_bt();
        p.step(&inp(1, None, true, vec![wifi(0), bt()], STOCK_DNS));
        p
    }
    fn bt60() -> Route {
        Route {
            metric: BT_DEMOTED_METRIC,
            ..bt()
        }
    }
    fn restore_set() -> Vec<Action> {
        vec![
            Action::DemoteBt(BGW),
            Action::RestoreWifi(WGW),
            Action::WriteResolv(STOCK_DNS.into()),
            Action::FlushCache,
        ]
    }

    #[test]
    fn wifi_ok_does_nothing() {
        let mut p = Policy::new();
        for t in 0..5 {
            assert!(p
                .step(&inp(t, Some(true), false, vec![wifi(0)], STOCK_DNS))
                .is_empty());
        }
        assert_eq!(
            p.status(false),
            r#"{"link":"off","uplink":"wifi","traffic":false}"#
        );
    }

    #[test]
    fn two_failures_want_bt() {
        let p = wanting_bt();
        assert_eq!(
            p.status(false),
            r#"{"link":"connecting","uplink":"none","traffic":false}"#
        );
    }

    #[test]
    fn one_failure_is_not_enough() {
        let mut p = Policy::new();
        let mut all = p.step(&inp(0, Some(false), false, vec![wifi(0)], STOCK_DNS));
        all.extend(p.step(&inp(10, Some(true), false, vec![wifi(0)], STOCK_DNS)));
        all.extend(p.step(&inp(20, Some(false), false, vec![wifi(0)], STOCK_DNS)));
        assert!(!all.contains(&Action::PanConnect));
    }

    #[test]
    fn bnep_up_takes_over() {
        let mut p = wanting_bt();
        let a = p.step(&inp(1, None, true, vec![wifi(0), bt()], STOCK_DNS));
        for want in [
            Action::SetMtu,
            Action::AddBtDefault(BGW),
            Action::DemoteWifi(WGW),
            Action::WriteResolv(DNS_BT.into()),
            Action::FlushCache,
        ] {
            assert!(a.contains(&want), "{want:?} missing from {a:?}");
        }
        assert_eq!(
            p.status(false),
            r#"{"link":"up","uplink":"bt","traffic":false}"#
        );
        assert_eq!(
            p.status(true),
            r#"{"link":"up","uplink":"bt","traffic":true}"#
        );
    }

    #[test]
    fn steady_bt_does_nothing() {
        let mut p = bt_up();
        let a = p.step(&inp(2, None, true, vec![bt(), wifi(50)], DNS_BT));
        assert!(a.is_empty(), "{a:?}");
    }

    #[test]
    fn new_wifi_default_demoted_while_bt() {
        let mut p = bt_up();
        let a = p.step(&inp(2, None, true, vec![bt(), wifi(50), wifi(0)], DNS_BT));
        assert_eq!(a, vec![Action::DemoteWifi(WGW), Action::FlushCache]);
    }

    #[test]
    fn resolv_rewritten_while_bt() {
        let mut p = bt_up();
        let fresh = "nameserver 10.0.0.1\n";
        let a = p.step(&inp(2, None, true, vec![bt(), wifi(50)], fresh));
        assert_eq!(a, vec![Action::WriteResolv(DNS_BT.into())]);
        let a = p.shutdown(&inp(3, None, true, vec![bt(), wifi(50)], DNS_BT));
        assert!(a.contains(&Action::WriteResolv(fresh.into())), "{a:?}");
    }

    #[test]
    fn three_successes_back_to_wifi() {
        let mut p = bt_up();
        let r = || vec![bt(), wifi(50)];
        assert!(p.step(&inp(10, Some(true), true, r(), DNS_BT)).is_empty());
        assert!(p.step(&inp(20, Some(true), true, r(), DNS_BT)).is_empty());
        let a = p.step(&inp(30, Some(true), true, r(), DNS_BT));
        let mut want = restore_set();
        want.push(Action::PanDisconnect);
        assert_eq!(a, want);
        assert_eq!(
            p.status(false),
            r#"{"link":"off","uplink":"wifi","traffic":false}"#
        );
    }

    #[test]
    fn bnep_loss_restores_wifi() {
        let mut p = bt_up();
        let a = p.step(&inp(2, None, false, vec![wifi(50)], DNS_BT));
        assert_eq!(a, restore_set()[1..].to_vec());
        assert_eq!(
            p.status(false),
            r#"{"link":"connecting","uplink":"none","traffic":false}"#
        );
        // no retry before the first backoff step
        assert!(p
            .step(&inp(3, None, false, vec![wifi(0)], STOCK_DNS))
            .is_empty());
        assert_eq!(
            p.step(&inp(7, None, false, vec![wifi(0)], STOCK_DNS)),
            vec![Action::PanConnect]
        );
    }

    #[test]
    fn backoff_caps_at_60s() {
        let mut p = wanting_bt();
        let mut at = vec![0];
        for t in 1..=200 {
            if p.step(&inp(t, None, false, vec![wifi(0)], STOCK_DNS))
                .contains(&Action::PanConnect)
            {
                at.push(t);
            }
        }
        assert_eq!(at, vec![0, 5, 15, 35, 75, 135, 195]);
    }

    #[test]
    fn start_cleans_leftover_state() {
        let mut p = Policy::resume(Some(STOCK_DNS.into()));
        let a = p.step(&inp(0, None, true, vec![bt(), wifi(50)], DNS_BT));
        assert_eq!(
            a,
            vec![
                Action::WriteResolv(STOCK_DNS.into()),
                Action::DemoteBt(BGW),
                Action::RestoreWifi(WGW),
                Action::FlushCache
            ]
        );
    }

    #[test]
    fn start_without_saved_dns_leaves_resolv() {
        let mut p = Policy::resume(None);
        let a = p.step(&inp(0, None, true, vec![bt(), wifi(50)], DNS_BT));
        assert_eq!(
            a,
            vec![
                Action::DemoteBt(BGW),
                Action::RestoreWifi(WGW),
                Action::FlushCache
            ]
        );
    }

    #[test]
    fn bt_route_kept_for_next_takeover() {
        let mut p = bt_up();
        for t in [10, 20, 30] {
            p.step(&inp(t, Some(true), true, vec![bt(), wifi(50)], DNS_BT));
        }
        // PAN still connected, its route demoted: the next Wi-Fi loss takes over at once
        let r = || vec![wifi(0), bt60()];
        p.step(&inp(40, Some(false), true, r(), STOCK_DNS));
        let a = p.step(&inp(50, Some(false), true, r(), STOCK_DNS));
        assert!(a.contains(&Action::AddBtDefault(BGW)), "{a:?}");
        assert!(!a.contains(&Action::PanConnect), "{a:?}");
    }

    #[test]
    fn renewed_bt_default_demoted_while_on_wifi() {
        let mut p = Policy::new();
        p.step(&inp(0, Some(true), false, vec![wifi(0)], STOCK_DNS));
        let a = p.step(&inp(1, None, true, vec![wifi(0), bt()], STOCK_DNS));
        assert_eq!(a, vec![Action::DemoteBt(BGW), Action::FlushCache]);
    }

    #[test]
    fn takeover_demotes_wifi_before_adding_bt() {
        let mut p = wanting_bt();
        let a = p.step(&inp(1, None, true, vec![wifi(0), bt()], STOCK_DNS));
        let at = |x: &Action| a.iter().position(|y| y == x).unwrap();
        assert!(
            at(&Action::DemoteWifi(WGW)) < at(&Action::AddBtDefault(BGW)),
            "{a:?}"
        );
    }

    #[test]
    fn shutdown_restores() {
        let mut p = bt_up();
        let a = p.shutdown(&inp(2, None, true, vec![bt(), wifi(50)], DNS_BT));
        let mut want = restore_set();
        want.push(Action::PanDisconnect);
        assert_eq!(a, want);
    }

    #[test]
    fn shutdown_on_wifi_does_nothing() {
        let mut p = Policy::new();
        p.step(&inp(0, Some(true), false, vec![wifi(0)], STOCK_DNS));
        assert!(p
            .shutdown(&inp(1, None, false, vec![wifi(0)], STOCK_DNS))
            .is_empty());
    }

    #[test]
    fn parse_proc_route_defaults() {
        let s =
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                 wlan0\t00000000\t0102A8C0\t0003\t0\t0\t50\t00000000\t0\t0\t0\n\
                 wlan0\t0002A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n\
                 bnep0\t00000000\t012CA8C0\t0003\t0\t0\t0\t00000000\t0\t0\t0\n";
        assert_eq!(
            parse_proc_route(s),
            vec![
                Route {
                    dev: "wlan0".into(),
                    gw: WGW,
                    metric: 50
                },
                Route {
                    dev: "bnep0".into(),
                    gw: BGW,
                    metric: 0
                },
            ]
        );
    }
}
