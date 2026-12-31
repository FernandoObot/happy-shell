use std::fs;

use crate::config::Config;
use crate::state::{BatteryState, BatteryStatus, SysState};

/// Poller for cheap /proc and /sys reads, with per-metric intervals (1 tick = 1 s).
#[derive(Debug, Default)]
pub struct Poller {
    prev_cpu: Option<(u64, u64)>,
    cpu_cd: u32,
    mem_cd: u32,
    temp_cd: u32,
    backlight_cd: u32,
    battery_cd: u32,
}

impl Poller {
    /// Poll due metrics into `sys`. Returns true when anything visible changed.
    ///
    /// In `live` mode (click on cpu / memory / temperature) those three
    /// metrics are refreshed on every tick (the app shortens its timer to
    /// 250 ms while live mode is active) and the slower backlight/battery
    /// cadence is paused, so only cheap /proc and sysfs reads run.
    pub fn poll(&mut self, sys: &mut SysState, cfg: &Config, live: bool) -> bool {
        let mut changed = false;

        // CPU usage: 2 s cadence normally, every tick in live mode.
        if live || self.cpu_cd == 0 {
            if let Some(cur) = read_cpu_times() {
                if let Some(prev) = self.prev_cpu {
                    let usage = cpu_usage(prev, cur);
                    if sys.cpu_usage != usage {
                        sys.cpu_usage = usage;
                        changed = true;
                    }
                }
                self.prev_cpu = Some(cur);
            }
            self.cpu_cd = if live { 0 } else { 2 };
        } else {
            self.cpu_cd -= 1;
        }

        // Memory: 5 s cadence normally, every tick in live mode.
        if live || self.mem_cd == 0 {
            let (used, total) = read_meminfo();
            if sys.mem_used != used || sys.mem_total != total {
                sys.mem_used = used;
                sys.mem_total = total;
                changed = true;
            }
            self.mem_cd = if live { 0 } else { 5 };
        } else {
            self.mem_cd -= 1;
        }

        // Temperature: 3 s cadence normally, every tick in live mode.
        if live || self.temp_cd == 0 {
            let zone = cfg.widget("temperature").i_or("thermal-zone", 3).max(0) as u32;
            let temp = read_temp(zone);
            if sys.temp_c != temp {
                sys.temp_c = temp;
                changed = true;
            }
            self.temp_cd = if live { 0 } else { 3 };
        } else {
            self.temp_cd -= 1;
        }

        // Backlight (2 ticks) and battery (10 ticks) keep their slow cadence
        // and are skipped while live mode runs.
        if !live {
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

            if self.battery_cd == 0 {
                let device = cfg.widget("battery").s_or("device", "BAT0");
                let battery = read_battery(&device);
                if sys.battery != battery {
                    sys.battery = battery;
                    changed = true;
                }
                self.battery_cd = 10;
            } else {
                self.battery_cd -= 1;
            }
        }

        changed
    }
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
    fn reads_host_metrics_without_panicking() {
        let (used, total) = read_meminfo();
        assert!(total == 0 || used <= total);
        if let Some(t) = read_temp(3) {
            assert!(t > -50 && t < 200);
        }
        let _ = read_battery("BAT0");
    }
}
