use std::fs;
use std::process::{Command, Stdio};
use std::time::Duration;

use calloop::channel::Sender;

use crate::config::Config;
use crate::state::{BatteryState, BatteryStatus, SysState, Update};

/// Poller for cheap /proc and /sys reads, with per-metric intervals (1 tick = 1 s).
#[derive(Debug, Default)]
pub struct Poller {
    prev_cpu: Option<(u64, u64)>,
    cpu_cd: u32,
    mem_cd: u32,
    temp_cd: u32,
    backlight_cd: u32,
}

impl Poller {
    fn sample_cpu(&mut self, sys: &mut SysState) -> bool {
        let Some(cur) = read_cpu_times() else {
            return false;
        };
        let mut changed = false;
        if let Some(prev) = self.prev_cpu {
            let usage = cpu_usage(prev, cur);
            if sys.cpu_usage != usage {
                sys.cpu_usage = usage;
                changed = true;
            }
        }
        self.prev_cpu = Some(cur);
        changed
    }

    fn sample_mem(&mut self, sys: &mut SysState) -> bool {
        let (used, total) = read_meminfo();
        if sys.mem_used != used || sys.mem_total != total {
            sys.mem_used = used;
            sys.mem_total = total;
            true
        } else {
            false
        }
    }

    fn sample_temp(&mut self, sys: &mut SysState, cfg: &Config) -> bool {
        let zone = cfg.widget("temperature").i_or("thermal-zone", 3).max(0) as u32;
        let temp = read_temp(zone);
        if sys.temp_c != temp {
            sys.temp_c = temp;
            true
        } else {
            false
        }
    }

    /// Force an immediate refresh of CPU, memory and temperature (bar click)
    /// and restart their normal countdowns (2 s / 5 s / 3 s).
    pub fn refresh_now(&mut self, sys: &mut SysState, cfg: &Config) -> bool {
        let mut changed = false;
        changed |= self.sample_cpu(sys);
        self.cpu_cd = 2;
        changed |= self.sample_mem(sys);
        self.mem_cd = 5;
        changed |= self.sample_temp(sys, cfg);
        self.temp_cd = 3;
        changed
    }

    /// Poll due metrics into `sys` (1 tick = 1 s). Returns true when anything
    /// visible changed.
    pub fn poll(&mut self, sys: &mut SysState, cfg: &Config) -> bool {
        let mut changed = false;

        // CPU usage (2 s window).
        if self.cpu_cd == 0 {
            changed |= self.sample_cpu(sys);
            self.cpu_cd = 2;
        } else {
            self.cpu_cd -= 1;
        }

        // Memory (5 s).
        if self.mem_cd == 0 {
            changed |= self.sample_mem(sys);
            self.mem_cd = 5;
        } else {
            self.mem_cd -= 1;
        }

        // Temperature (3 s).
        if self.temp_cd == 0 {
            changed |= self.sample_temp(sys, cfg);
            self.temp_cd = 3;
        } else {
            self.temp_cd -= 1;
        }

        // Backlight (2 s).
        if self.backlight_cd == 0 {
            let device = cfg.widget("backlight").s_or("device", "intel_backlight");
            let pct = read_backlight(&device);
            if sys.backlight_percent != pct {
                sys.backlight_percent = pct;
                changed = true;
            }
            self.backlight_cd = 2;
        } else {
            self.backlight_cd -= 1;
        }

        // Battery is not polled here: it is event-driven (netlink power_supply
        // uevents) with a slow fallback in the app (see refresh_battery).
        changed
    }

    /// Read the battery now and update `sys.battery`. Returns true if changed.
    pub fn refresh_battery(&mut self, sys: &mut SysState, cfg: &Config) -> bool {
        let device = cfg.widget("battery").s_or("device", "BAT0");
        let battery = read_battery(&device);
        if sys.battery != battery {
            sys.battery = battery;
            true
        } else {
            false
        }
    }
}

/// Raise/lower the backlight by 10 % with `brightnessctl` (same tool the
/// niri brightness keys use) and return the resulting percentage from sysfs.
pub fn step_backlight(cfg: &Config, delta: i32) -> Option<u8> {
    let step = if delta >= 0 { "+10%" } else { "10%-" };
    let status = Command::new("brightnessctl")
        .args(["--class=backlight", "set", step])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let device = cfg.widget("backlight").s_or("device", "intel_backlight");
    read_backlight(&device)
}

fn read_cpu_times() -> Option<(u64, u64)> {
    let stat = fs::read_to_string("/proc/stat").ok()?;
    let line = stat.lines().next()?;
    let mut it = line
        .split_whitespace()
        .skip(1)
        .filter_map(|v| v.parse::<u64>().ok());
    let user = it.next()?;
    let nice = it.next()?;
    let system = it.next()?;
    let idle = it.next()?;
    let iowait = it.next().unwrap_or(0);
    let irq = it.next().unwrap_or(0);
    let softirq = it.next().unwrap_or(0);
    let steal = it.next().unwrap_or(0);
    let idle_all = idle + iowait;
    let total = user + nice + system + idle + iowait + irq + softirq + steal;
    Some((total, idle_all))
}

fn cpu_usage(prev: (u64, u64), cur: (u64, u64)) -> u8 {
    let total = cur.0.saturating_sub(prev.0);
    if total == 0 {
        return 0;
    }
    let idle = cur.1.saturating_sub(prev.1).min(total);
    (((total - idle) as f64 / total as f64) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u8
}

fn read_meminfo() -> (u64, u64) {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut total = 0u64;
    let mut available = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = parse_kb(rest);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            available = parse_kb(rest);
        }
    }
    (total.saturating_sub(available), total)
}

fn parse_kb(rest: &str) -> u64 {
    rest.split_whitespace()
        .next()
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0)
        .saturating_mul(1024)
}

fn read_temp(zone: u32) -> Option<i32> {
    let raw = fs::read_to_string(format!("/sys/class/thermal/thermal_zone{zone}/temp")).ok()?;
    let milli: i32 = raw.trim().parse().ok()?;
    Some(milli / 1000)
}

fn read_backlight(device: &str) -> Option<u8> {
    let base = format!("/sys/class/backlight/{device}");
    let cur: u64 = fs::read_to_string(format!("{base}/brightness"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let max: u64 = fs::read_to_string(format!("{base}/max_brightness"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if max == 0 {
        return None;
    }
    Some(
        ((cur as f64 / max as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8,
    )
}

fn read_battery(device: &str) -> BatteryState {
    let base = format!("/sys/class/power_supply/{device}");
    let Ok(cap) = fs::read_to_string(format!("{base}/capacity")) else {
        return BatteryState::default();
    };
    let capacity: u8 = cap.trim().parse().unwrap_or(0);
    let status_raw = fs::read_to_string(format!("{base}/status")).unwrap_or_default();
    let status = match status_raw.trim() {
        "Charging" => BatteryStatus::Charging,
        "Discharging" => BatteryStatus::Discharging,
        "Full" => BatteryStatus::Full,
        "Not charging" => BatteryStatus::NotCharging,
        _ => BatteryStatus::Unknown,
    };
    let minutes_left = if status == BatteryStatus::Discharging {
        let now: Option<u64> = fs::read_to_string(format!("{base}/energy_now"))
            .ok()
            .and_then(|s| s.trim().parse().ok());
        let power: Option<u64> = fs::read_to_string(format!("{base}/power_now"))
            .ok()
            .and_then(|s| s.trim().parse().ok());
        match (now, power) {
            (Some(energy), Some(power)) if power > 0 => {
                Some((energy as f64 / power as f64 * 60.0).round() as u32)
            }
            _ => None,
        }
    } else {
        None
    };
    BatteryState {
        present: true,
        capacity,
        status,
        minutes_left,
    }
}

/// True for kernel uevent messages coming from the power_supply subsystem
/// (charger plug/unplug, battery status/capacity changes).
fn is_power_supply_uevent(msg: &[u8]) -> bool {
    msg.split(|&b| b == 0)
        .any(|field| field == b"SUBSYSTEM=power_supply")
}

fn open_uevent_socket() -> Option<libc::c_int> {
    unsafe {
        let fd = libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
            libc::NETLINK_KOBJECT_UEVENT,
        );
        if fd < 0 {
            return None;
        }
        let mut addr: libc::sockaddr_nl = std::mem::zeroed();
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        addr.nl_pid = 0;
        addr.nl_groups = 1;
        let len = std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t;
        if libc::bind(
            fd,
            &addr as *const libc::sockaddr_nl as *const libc::sockaddr,
            len,
        ) < 0
        {
            libc::close(fd);
            return None;
        }
        Some(fd)
    }
}

/// Listen to kernel `power_supply` uevents on a blocking netlink socket and
/// notify the UI (`Update::BatteryChanged`) only when the charger is plugged /
/// unplugged or the battery reports a change. No periodic sysfs reads here;
/// the thread sleeps in `recv` consuming zero CPU (the app keeps a 30 s
/// safety fallback in case an event is ever missed).
pub fn spawn_battery_events(tx: Sender<Update>) {
    let _ = std::thread::Builder::new()
        .name("battery-uevent".into())
        .spawn(move || {
            loop {
                let Some(fd) = open_uevent_socket() else {
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                };
                let mut buf = [0u8; 4096];
                loop {
                    let n = unsafe {
                        libc::recv(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0)
                    };
                    if n < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if n > 0 && is_power_supply_uevent(&buf[..n as usize]) {
                        if tx.send(Update::BatteryChanged).is_err() {
                            unsafe {
                                libc::close(fd);
                            }
                            return;
                        }
                    }
                }
                unsafe {
                    libc::close(fd);
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_usage_is_delta_based() {
        assert_eq!(cpu_usage((100, 50), (200, 100)), 50);
        assert_eq!(cpu_usage((100, 50), (100, 50)), 0);
        assert_eq!(cpu_usage((100, 50), (200, 150)), 0);
        assert_eq!(cpu_usage((0, 0), (100, 0)), 100);
    }

    #[test]
    fn filters_power_supply_uevents() {
        let battery = b"change@/devices/LNXSYSTM:00/.../BAT0\0ACTION=change\0SUBSYSTEM=power_supply\0POWER_SUPPLY_NAME=BAT0\0";
        assert!(is_power_supply_uevent(battery));
        let ac = b"change@/devices/.../AC\0ACTION=change\0SUBSYSTEM=power_supply\0POWER_SUPPLY_NAME=AC\0";
        assert!(is_power_supply_uevent(ac));
        let input = b"add@/devices/.../input/input3\0ACTION=add\0SUBSYSTEM=input\0";
        assert!(!is_power_supply_uevent(input));
        assert!(!is_power_supply_uevent(b""));
    }

    #[test]
    fn refresh_now_restarts_normal_cooldowns() {
        let cfg = Config::default();
        let mut p = Poller::default();
        let mut sys = SysState::default();
        let _ = p.refresh_now(&mut sys, &cfg);
        assert_eq!((p.cpu_cd, p.mem_cd, p.temp_cd), (2, 5, 3));
        let _ = p.poll(&mut sys, &cfg);
        assert_eq!((p.cpu_cd, p.mem_cd, p.temp_cd), (1, 4, 2));
        // Clicking again refreshes immediately and restarts the cadence.
        let _ = p.refresh_now(&mut sys, &cfg);
        assert_eq!((p.cpu_cd, p.mem_cd, p.temp_cd), (2, 5, 3));
    }

    #[test]
    fn reads_host_metrics_without_panicking() {
        let (used, total) = read_meminfo();
        assert!(total == 0 || used <= total);
        if let Some(t) = read_temp(3) {
            assert!(t > -50 && t < 200);
        }
        let _ = read_battery("BAT0");
    }
}
