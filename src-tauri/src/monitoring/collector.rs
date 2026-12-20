use std::collections::HashMap;
use tauri::Emitter;
use thiserror::Error;
use tokio::task::JoinHandle;

use crate::ssh::client::{SharedHandle, exec_on_connection};
use crate::state::{AppState, SystemStats};
use tauri::Manager;

#[derive(Debug, Error)]
pub enum CollectorError {
    #[error("Not connected to {0}")]
    NotConnected(String),
    #[error("Parse error: {0}")]
    ParseError(String),
    #[error("Command failed: {0}")]
    CommandFailed(String),
}

pub struct MonitoringCollector {
    tasks: HashMap<String, JoinHandle<()>>,
}

impl MonitoringCollector {
    pub fn new() -> Self {
        Self {
            tasks: HashMap::new(),
        }
    }

    pub fn start(
        &mut self,
        connection_id: &str,
        handle: SharedHandle,
        app_handle: tauri::AppHandle,
    ) {
        // Stop existing task if any
        self.stop(connection_id);

        let id = connection_id.to_string();
        let task = tokio::spawn(async move {
            monitoring_loop(id, handle, app_handle).await;
        });
        self.tasks.insert(connection_id.to_string(), task);
        tracing::info!("Started monitoring for {}", connection_id);
    }

    pub fn start_wsl(
        &mut self,
        connection_id: &str,
        distro: &str,
        app_handle: tauri::AppHandle,
    ) {
        self.stop(connection_id);

        let id = connection_id.to_string();
        let distro_name = distro.to_string();
        let task = tokio::spawn(async move {
            wsl_monitoring_loop(id, distro_name, app_handle).await;
        });
        self.tasks.insert(connection_id.to_string(), task);
        tracing::info!("Started WSL monitoring for {} ({})", connection_id, distro);
    }

    pub fn stop(&mut self, connection_id: &str) {
        if let Some(task) = self.tasks.remove(connection_id) {
            task.abort();
            tracing::info!("Stopped monitoring for {}", connection_id);
        }
    }

    pub fn is_monitoring(&self, connection_id: &str) -> bool {
        self.tasks.contains_key(connection_id)
    }
}

impl Default for MonitoringCollector {
    fn default() -> Self {
        Self::new()
    }
}

/// Prints the CPU sensors it can read, one `<source> <name> <millidegrees>`
/// line each, for `parse_cpu_temp` to choose from. Run under `sh`, since the
/// login shell may not be a Bourne shell, and with builtins only, to cost the
/// server as little as the rest of the poll does. Only CPU drivers and zones
/// are read: a disk's sensor (drivetemp) can wake the disk up. Before Linux
/// 3.15 or so a hwmon device kept its files in its `device` directory.
macro_rules! temps_script {
    () => {
        concat!(
            "for d in /sys/class/hwmon/hwmon*; do ",
            "[ -r $d/name ] || d=$d/device; ",
            "{ read -r n < $d/name; } 2>/dev/null || continue; ",
            "case $n in coretemp|k10temp|k8temp|zenpower|via_cputemp) ;; *) continue ;; esac; ",
            "for f in $d/temp1_input $d/temp2_input; do ",
            "{ read -r t < $f; } 2>/dev/null && { echo \"hwmon $n $t\"; break; }; ",
            "done; ",
            "done; ",
            "for z in /sys/class/thermal/thermal_zone*; do ",
            "{ read -r n < $z/type; } 2>/dev/null || continue; ",
            "case $n in *pkg*|*cpu*|*CPU*|*soc*|*SOC*|acpitz) ;; *) continue ;; esac; ",
            "{ read -r t < $z/temp; } 2>/dev/null && echo \"zone $n $t\"; ",
            "done"
        )
    };
}

/// Single command that grabs memory, disk, users and CPU temperature in one
/// shot. CPU is handled separately with two snapshots.
/// Uses `w -hs` (more reliable than `who` on minimal systems), falls back to `who`.
const STATS_COMMAND: &str = concat!(
    "cat /proc/meminfo 2>/dev/null; echo '===REACH_SEP==='; ",
    "df -P / 2>/dev/null; echo '===REACH_SEP==='; ",
    "w -hs 2>/dev/null || who 2>/dev/null; echo '===REACH_SEP==='; ",
    "sh -c '", temps_script!(), "' 2>/dev/null"
);

/// Read the first "cpu " line from /proc/stat.
const CPU_COMMAND: &str = "head -1 /proc/stat";

/// Read network interface counters from /proc/net/dev.
const NET_COMMAND: &str = "cat /proc/net/dev 2>/dev/null";

#[derive(Default, Clone, Copy)]
struct CpuSnapshot {
    total: u64,
    idle: u64,
}

#[derive(Default, Clone, Copy)]
struct NetSnapshot {
    rx_bytes: u64,
    tx_bytes: u64,
}

async fn monitoring_loop(
    connection_id: String,
    handle: SharedHandle,
    app_handle: tauri::AppHandle,
) {
    let event_name = format!("monitoring-{}", connection_id);
    let mut prev_cpu = CpuSnapshot::default();

    tracing::info!("Monitoring loop starting for {}", connection_id);

    loop {
        // Take first CPU + network snapshot
        let cpu1 = read_cpu_snapshot(&handle).await.unwrap_or_default();
        let net1 = read_net_snapshot(&handle).await.unwrap_or_default();
        tracing::debug!("CPU snapshot 1: total={}, idle={}", cpu1.total, cpu1.idle);

        // Small delay between readings for delta
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Take second CPU + network snapshot
        let cpu2 = read_cpu_snapshot(&handle).await.unwrap_or_default();
        let net2 = read_net_snapshot(&handle).await.unwrap_or_default();

        // Compute network bytes/sec (scale 500ms delta to per-second)
        let net_down = if net2.rx_bytes >= net1.rx_bytes { (net2.rx_bytes - net1.rx_bytes) * 2 } else { 0 };
        let net_up = if net2.tx_bytes >= net1.tx_bytes { (net2.tx_bytes - net1.tx_bytes) * 2 } else { 0 };

        // Compute CPU% from delta (or from previous loop iteration if delta is 0)
        let cpu = if cpu2.total > cpu1.total {
            let total_delta = cpu2.total - cpu1.total;
            let idle_delta = cpu2.idle - cpu1.idle;
            ((total_delta - idle_delta) as f64 / total_delta as f64 * 100.0).round()
        } else if cpu2.total > prev_cpu.total {
            let total_delta = cpu2.total - prev_cpu.total;
            let idle_delta = cpu2.idle - prev_cpu.idle;
            ((total_delta - idle_delta) as f64 / total_delta as f64 * 100.0).round()
        } else {
            0.0
        };
        prev_cpu = cpu2;

        // Fetch memory, disk, users
        match exec_on_connection(&handle, STATS_COMMAND).await {
            Ok(output) => {
                tracing::info!("Monitoring data: {} bytes, sections: {}", output.len(), output.matches("===REACH_SEP===").count());

                let sections: Vec<&str> = output.split("===REACH_SEP===").collect();

                let (ram_total, ram_used) = sections
                    .first()
                    .map(|s| parse_memory(s))
                    .unwrap_or((0, 0));
                let ram = if ram_total > 0 {
                    (ram_used as f64 / ram_total as f64) * 100.0
                } else {
                    0.0
                };
                let disk = sections.get(1).map(|s| parse_disk(s)).unwrap_or(0.0);
                let users = sections
                    .get(2)
                    .map(|s| parse_users(s))
                    .unwrap_or_default();
                let cpu_temp = sections.get(3).and_then(|s| parse_cpu_temp(s));

                let stats = SystemStats {
                    cpu,
                    ram,
                    ram_total,
                    ram_used,
                    disk,
                    users,
                    net_up,
                    net_down,
                    cpu_temp,
                };

                // Store in AppState for polling
                {
                    let state = app_handle.state::<AppState>();
                    let mut monitoring = state.monitoring.write().await;
                    monitoring.insert(connection_id.clone(), stats.clone());
                }

                // Also emit event for real-time listeners
                let _ = app_handle.emit(&event_name, &stats);
            }
            Err(e) => {
                tracing::warn!(
                    "Monitoring command failed for {}: {}",
                    connection_id,
                    e
                );
            }
        }

        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
}

async fn read_cpu_snapshot(handle: &SharedHandle) -> Option<CpuSnapshot> {
    let output = exec_on_connection(handle, CPU_COMMAND).await.ok()?;
    for line in output.lines() {
        if line.starts_with("cpu ") {
            let values: Vec<u64> = line
                .split_whitespace()
                .skip(1)
                .filter_map(|s| s.parse().ok())
                .collect();

            if values.len() >= 5 {
                let total: u64 = values.iter().sum();
                // idle (index 3) + iowait (index 4)
                let idle = values[3] + values.get(4).copied().unwrap_or(0);
                return Some(CpuSnapshot { total, idle });
            }
        }
    }
    None
}

/// Read total RX/TX bytes across all non-loopback interfaces from /proc/net/dev.
async fn read_net_snapshot(handle: &SharedHandle) -> Option<NetSnapshot> {
    let output = exec_on_connection(handle, NET_COMMAND).await.ok()?;
    let mut rx_total: u64 = 0;
    let mut tx_total: u64 = 0;

    for line in output.lines() {
        let line = line.trim();
        // Skip header lines and loopback
        if !line.contains(':') || line.starts_with("lo:") || line.starts_with("Inter") || line.starts_with("face") {
            continue;
        }
        // Format: "eth0: rx_bytes rx_packets ... tx_bytes tx_packets ..."
        if let Some(data) = line.split(':').nth(1) {
            let values: Vec<u64> = data.split_whitespace().filter_map(|s| s.parse().ok()).collect();
            if values.len() >= 10 {
                rx_total += values[0]; // receive bytes
                tx_total += values[8]; // transmit bytes
            }
        }
    }

    Some(NetSnapshot { rx_bytes: rx_total, tx_bytes: tx_total })
}

fn parse_memory(output: &str) -> (u64, u64) {
    let mut total: u64 = 0;
    let mut free: u64 = 0;
    let mut available: u64 = 0;
    let mut buffers: u64 = 0;
    let mut cached: u64 = 0;
    let mut has_available = false;

    for line in output.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 {
            let value: u64 = parts[1].parse().unwrap_or(0);
            match parts[0] {
                "MemTotal:" => total = value * 1024,
                "MemFree:" => free = value * 1024,
                "MemAvailable:" => {
                    available = value * 1024;
                    has_available = true;
                }
                "Buffers:" => buffers = value * 1024,
                "Cached:" => cached = value * 1024,
                _ => {}
            }
        }
    }

    // Prefer MemAvailable (modern kernels), fall back to free+buffers+cached
    let used = if has_available {
        total.saturating_sub(available)
    } else {
        total.saturating_sub(free + buffers + cached)
    };
    (total, used)
}

fn parse_disk(output: &str) -> f64 {
    for line in output.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 5 {
            if let Some(pct) = parts[4].strip_suffix('%') {
                return pct.parse().unwrap_or(0.0);
            }
        }
    }
    0.0
}

fn parse_users(output: &str) -> Vec<String> {
    // `w -hs` format: "root  pts/0  192.168.1.1  0.00s -bash"
    // `who` format:   "root  pts/0  2024-01-01 12:00 (192.168.1.1)"
    let mut users: Vec<String> = output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() < 2 {
                return parts.first().map(|s| s.to_string());
            }

            let user = parts[0];
            let tty = parts[1];

            // Extract source IP/hostname:
            // `who`: last field in parentheses, e.g. (178.202.144.245)
            // `w -hs`: 3rd field is the source host/IP
            let source = parts
                .iter()
                .rev()
                .find(|p| p.starts_with('(') && p.ends_with(')'))
                .map(|p| p[1..p.len() - 1].to_string())
                .or_else(|| {
                    if parts.len() >= 3
                        && (parts[2].contains('.') || parts[2].contains(':'))
                    {
                        Some(parts[2].to_string())
                    } else {
                        None
                    }
                });

            match source {
                Some(src) => Some(format!("{}@{} ({})", user, tty, src)),
                None => Some(format!("{}@{}", user, tty)),
            }
        })
        .collect();
    users.sort();
    users.dedup();
    users
}

/// The CPU's temperature in degrees Celsius, from what `temps_script` read.
/// A CPU driver's own sensor is the best guess (the package, or Tctl on AMD),
/// then a thermal zone named for the package, the CPU or the SoC (ARM boards
/// and VMs), and last the ACPI zone, which is often the motherboard. With more
/// than one of the best kind (two sockets) the hottest counts.
fn parse_cpu_temp(output: &str) -> Option<f64> {
    let mut best: Option<(u8, f64)> = None;
    for line in output.lines() {
        let mut fields = line.split_whitespace();
        let (Some(source), Some(name), Some(value)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Ok(raw) = value.parse::<f64>() else { continue };
        let name = name.to_ascii_lowercase();
        let rank = match source {
            "hwmon" => 0,
            "zone" if name.contains("pkg") => 1,
            "zone" if name.contains("cpu") => 2,
            "zone" if name.contains("soc") => 3,
            "zone" if name == "acpitz" => 4,
            _ => continue,
        };
        // Millidegrees, as sysfs gives them, but a few old ARM kernels give
        // whole degrees. Nothing in a server reads under 1 degree.
        let celsius = if raw.abs() >= 1000.0 { raw / 1000.0 } else { raw };
        // A sensor with nothing behind it reads 0 or something absurd.
        if !(1.0..=150.0).contains(&celsius) {
            continue;
        }
        best = match best {
            Some((r, t)) if r < rank || (r == rank && t >= celsius) => Some((r, t)),
            _ => Some((rank, celsius)),
        };
    }
    best.map(|(_, t)| t.round())
}

// ==================== WSL Monitoring ====================

const WSL_ALL_STATS_COMMAND: &str = concat!(
    "c1=$(head -1 /proc/stat 2>/dev/null); ",
    "n1=$(cat /proc/net/dev 2>/dev/null); ",
    "sleep 0.5; ",
    "c2=$(head -1 /proc/stat 2>/dev/null); ",
    "n2=$(cat /proc/net/dev 2>/dev/null); ",
    "echo \"$c1\"; echo '===REACH_SEP==='; ",
    "echo \"$c2\"; echo '===REACH_SEP==='; ",
    "echo \"$n1\"; echo '===REACH_SEP==='; ",
    "echo \"$n2\"; echo '===REACH_SEP==='; ",
    "cat /proc/meminfo 2>/dev/null; echo '===REACH_SEP==='; ",
    "df -P / 2>/dev/null; echo '===REACH_SEP==='; ",
    "w -hs 2>/dev/null || who 2>/dev/null"
);

async fn exec_wsl(distro: &str, cmd: &str) -> Result<String, String> {
    let mut args = Vec::new();
    if !distro.is_empty() {
        args.extend(["-d", distro]);
    }
    args.extend(["-e", "sh", "-c", cmd]);
    crate::wsl::run(&args, crate::wsl::RUN_WITHIN).await
}

fn parse_cpu_stat(output: &str) -> Option<CpuSnapshot> {
    for line in output.lines() {
        if line.starts_with("cpu ") {
            let values: Vec<u64> = line
                .split_whitespace()
                .skip(1)
                .filter_map(|s| s.parse().ok())
                .collect();

            if values.len() >= 5 {
                let total: u64 = values.iter().sum();
                let idle = values[3] + values.get(4).copied().unwrap_or(0);
                return Some(CpuSnapshot { total, idle });
            }
        }
    }
    None
}

fn parse_net_dev(output: &str) -> Option<NetSnapshot> {
    let mut rx_total: u64 = 0;
    let mut tx_total: u64 = 0;

    for line in output.lines() {
        let line = line.trim();
        if !line.contains(':') || line.starts_with("lo:") || line.starts_with("Inter") || line.starts_with("face") {
            continue;
        }
        if let Some(data) = line.split(':').nth(1) {
            let values: Vec<u64> = data.split_whitespace().filter_map(|s| s.parse().ok()).collect();
            if values.len() >= 10 {
                rx_total += values[0];
                tx_total += values[8];
            }
        }
    }

    Some(NetSnapshot { rx_bytes: rx_total, tx_bytes: tx_total })
}

async fn wsl_monitoring_loop(
    connection_id: String,
    distro: String,
    app_handle: tauri::AppHandle,
) {
    let event_name = format!("monitoring-{}", connection_id);
    let mut prev_cpu = CpuSnapshot::default();

    loop {
        // Run only ONE wsl.exe process per cycle to collect all metrics in a single shot
        if let Ok(output) = exec_wsl(&distro, WSL_ALL_STATS_COMMAND).await {
            let sections: Vec<&str> = output.split("===REACH_SEP===").collect();
            if sections.len() >= 7 {
                let cpu1 = sections.first().and_then(|s| parse_cpu_stat(s)).unwrap_or_default();
                let cpu2 = sections.get(1).and_then(|s| parse_cpu_stat(s)).unwrap_or_default();
                let net1 = sections.get(2).and_then(|s| parse_net_dev(s)).unwrap_or_default();
                let net2 = sections.get(3).and_then(|s| parse_net_dev(s)).unwrap_or_default();

                let net_down = if net2.rx_bytes >= net1.rx_bytes { (net2.rx_bytes - net1.rx_bytes) * 2 } else { 0 };
                let net_up = if net2.tx_bytes >= net1.tx_bytes { (net2.tx_bytes - net1.tx_bytes) * 2 } else { 0 };

                let cpu = if cpu2.total > cpu1.total {
                    let total_delta = cpu2.total - cpu1.total;
                    let idle_delta = cpu2.idle - cpu1.idle;
                    ((total_delta - idle_delta) as f64 / total_delta as f64 * 100.0).round()
                } else if cpu2.total > prev_cpu.total {
                    let total_delta = cpu2.total - prev_cpu.total;
                    let idle_delta = cpu2.idle - prev_cpu.idle;
                    ((total_delta - idle_delta) as f64 / total_delta as f64 * 100.0).round()
                } else {
                    0.0
                };
                prev_cpu = cpu2;

                let (ram_total, ram_used) = sections.get(4).map(|s| parse_memory(s)).unwrap_or((0, 0));
                let ram = if ram_total > 0 { (ram_used as f64 / ram_total as f64) * 100.0 } else { 0.0 };
                let disk = sections.get(5).map(|s| parse_disk(s)).unwrap_or(0.0);
                let users = sections.get(6).map(|s| parse_users(s)).unwrap_or_default();

                // WSL sees no sensors: the host's are Windows's.
                let stats = SystemStats {
                    cpu,
                    ram,
                    ram_total,
                    ram_used,
                    disk,
                    users,
                    net_up,
                    net_down,
                    cpu_temp: None,
                };

                {
                    let state = app_handle.state::<AppState>();
                    let mut monitoring = state.monitoring.write().await;
                    monitoring.insert(connection_id.clone(), stats.clone());
                }
                let _ = app_handle.emit(&event_name, &stats);
            }
        }

        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cpu_drivers_sensor_wins() {
        let out = "hwmon coretemp 48000\nzone acpitz 27800\nzone x86_pkg_temp 47000\n";
        assert_eq!(parse_cpu_temp(out), Some(48.0));
    }

    #[test]
    fn the_hottest_socket_counts() {
        let out = "hwmon coretemp 41000\nhwmon coretemp 56500\n";
        assert_eq!(parse_cpu_temp(out), Some(57.0));
    }

    #[test]
    fn zones_go_by_what_they_measure() {
        assert_eq!(parse_cpu_temp("zone acpitz 30000\nzone cpu-thermal 61302\n"), Some(61.0));
        assert_eq!(parse_cpu_temp("zone soc_thermal 52000\nzone cpu0-thermal 49000\n"), Some(49.0));
        assert_eq!(parse_cpu_temp("zone acpitz 27800\n"), Some(28.0));
    }

    #[test]
    fn whole_degrees_and_dead_sensors() {
        assert_eq!(parse_cpu_temp("zone cpu_thermal 45\n"), Some(45.0));
        assert_eq!(parse_cpu_temp("zone cpu_thermal 0\nzone acpitz 40000\n"), Some(40.0));
        assert_eq!(parse_cpu_temp("zone cpu_thermal -273000\n"), None);
    }

    #[test]
    fn nothing_readable_is_no_temperature() {
        assert_eq!(parse_cpu_temp(""), None);
        assert_eq!(parse_cpu_temp("zone gpu_thermal 50000\nhwmon\ngarbage line here\n"), None);
    }

    #[test]
    fn the_script_has_no_single_quote() {
        // It goes inside sh -c '...'.
        assert!(!temps_script!().contains('\''));
    }
}
