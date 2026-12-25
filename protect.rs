//! The protection checks: firewall, antivirus, VPN, a waiting restart.
//! Everything is only read, with no administrator rights, and stays on this PC.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, NetFwPolicy2, NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD,
};
use windows::Win32::System::SecurityCenter::{
    WscGetSecurityProviderHealth, WSC_SECURITY_PROVIDER_ANTIVIRUS, WSC_SECURITY_PROVIDER_HEALTH,
    WSC_SECURITY_PROVIDER_HEALTH_GOOD, WSC_SECURITY_PROVIDER_HEALTH_NOTMONITORED, WSC_SECURITY_PROVIDER_HEALTH_SNOOZE,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;

/// How one check came out. Later ones are worse.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum State {
    Good,
    /// Just a fact, neither good nor bad (such as "VPN not connected").
    Info,
    /// Worth a look.
    Warn,
    /// A protection is off.
    Bad,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Check {
    pub key: String,
    pub value: String,
    pub state: State,
}

fn check(key: &str, value: impl Into<String>, state: State) -> Check {
    Check { key: key.to_string(), value: value.into(), state }
}

/// The worst result, and how many checks share it. Facts count as good.
pub fn verdict(checks: &[Check]) -> (State, usize) {
    let worst = checks.iter().map(|c| c.state).filter(|s| *s != State::Info).max().unwrap_or(State::Good);
    (worst, if worst == State::Good { 0 } else { checks.iter().filter(|c| c.state == worst).count() })
}

fn firewall(checks: &mut Vec<Check>) {
    let policy: windows::core::Result<INetFwPolicy2> = unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER) };
    let Ok(policy) = policy else {
        checks.push(check("Firewall", "could not be read", State::Warn));
        return;
    };
    let in_use = unsafe { policy.CurrentProfileTypes() }.unwrap_or(0);
    for (name, kind) in [
        ("Firewall, home or work network", NET_FW_PROFILE2_PRIVATE),
        ("Firewall, public network", NET_FW_PROFILE2_PUBLIC),
        ("Firewall, company network", NET_FW_PROFILE2_DOMAIN),
    ] {
        let now = if in_use & kind.0 != 0 { ", in use now" } else { "" };
        match unsafe { policy.get_FirewallEnabled(kind) } {
            Ok(on) if on.as_bool() => checks.push(check(name, format!("On{now}"), State::Good)),
            Ok(_) => checks.push(check(name, format!("Off{now}"), State::Bad)),
            Err(_) => checks.push(check(name, "could not be read", State::Warn)),
        }
    }
}

/// What Windows Security itself concludes about the antivirus, whichever product it is.
fn antivirus(checks: &mut Vec<Check>) {
    let mut health = WSC_SECURITY_PROVIDER_HEALTH::default();
    let read = unsafe { WscGetSecurityProviderHealth(WSC_SECURITY_PROVIDER_ANTIVIRUS.0 as u32, &mut health) };
    checks.push(match read {
        Ok(()) if health == WSC_SECURITY_PROVIDER_HEALTH_GOOD => check("Antivirus, as Windows Security judges it", "Good", State::Good),
        Ok(()) if health == WSC_SECURITY_PROVIDER_HEALTH_SNOOZE => check("Antivirus, as Windows Security judges it", "Snoozed", State::Warn),
        Ok(()) if health == WSC_SECURITY_PROVIDER_HEALTH_NOTMONITORED => check("Antivirus, as Windows Security judges it", "Not watched", State::Warn),
        Ok(()) => check("Antivirus, as Windows Security judges it", "Needs attention", State::Bad),
        Err(_) => check("Antivirus", "could not be read", State::Info),
    });
}

fn number(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = 4u32;
    unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key, name, RRF_RT_REG_DWORD, None, Some(&mut value as *mut u32 as *mut _), Some(&mut size)).is_ok().then_some(value) }
}

fn key_exists(key: PCWSTR) -> bool {
    let mut opened = HKEY::default();
    unsafe {
        let found = RegOpenKeyExW(HKEY_LOCAL_MACHINE, key, 0, KEY_READ, &mut opened).is_ok();
        if found {
            let _ = RegCloseKey(opened);
        }
        found
    }
}

/// How old Defender's definitions are, in hours.
fn definitions_age() -> Option<f64> {
    let mut stamp = 0u64;
    let mut size = 8u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows Defender\\Signature Updates"),
            w!("SignaturesLastUpdated"),
            RRF_RT_REG_BINARY,
            None,
            Some(&mut stamp as *mut u64 as *mut _),
            Some(&mut size),
        )
    };
    if read.is_err() || stamp == 0 {
        return None;
    }
    let now: FILETIME = unsafe { GetSystemTimeAsFileTime() };
    let now = ((now.dwHighDateTime as u64) << 32) | now.dwLowDateTime as u64;
    Some(now.saturating_sub(stamp) as f64 / 10_000_000.0 / 3600.0)
}

/// The words and the verdict for definitions of the given age.
pub fn definitions(hours: f64) -> (String, State) {
    let words = if hours < 1.0 {
        "Updated within the hour".to_string()
    } else if hours < 48.0 {
        format!("Updated {hours:.0} hours ago")
    } else {
        format!("Updated {:.0} days ago", hours / 24.0)
    };
    (words, if hours >= 7.0 * 24.0 { State::Bad } else if hours >= 3.0 * 24.0 { State::Warn } else { State::Good })
}

fn defender(checks: &mut Vec<Check>) {
    const LIVE: PCWSTR = w!("SOFTWARE\\Microsoft\\Windows Defender\\Real-Time Protection");
    if key_exists(LIVE) {
        // The value is only there, and 1, when live protection has been turned off.
        let off = number(LIVE, w!("DisableRealtimeMonitoring")) == Some(1);
        checks.push(check("Defender live protection", if off { "Off" } else { "On" }, if off { State::Bad } else { State::Good }));
    }
    if let Some(hours) = definitions_age() {
        let (words, state) = definitions(hours);
        checks.push(check("Defender definitions", words, state));
    }
}

/// Whether an adapter that is up looks like a VPN, from its kind and its name.
/// Kind 23 is a dial-up style link, 53 a virtual adapter (WireGuard and most VPNs), 131 a tunnel.
pub fn looks_like_vpn(kind: u32, hardware: bool, name: &str) -> bool {
    let name = name.to_lowercase();
    let built_in = ["teredo", "6to4", "ip-https", "isatap", "wan miniport", "loopback", "hyper-v", "vethernet", "vswitch", "bluetooth", "wi-fi direct", "kernel debug"];
    !hardware && matches!(kind, 23 | 53 | 131) && !built_in.iter().any(|b| name.contains(b))
}

fn vpn(checks: &mut Vec<Check>) {
    let mut connected: Vec<String> = Vec::new();
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table).is_ok() && !table.is_null() {
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
            for row in rows {
                let text = |chars: &[u16]| String::from_utf16_lossy(&chars[..chars.iter().position(|&c| c == 0).unwrap_or(chars.len())]);
                let (alias, about) = (text(&row.Alias), text(&row.Description));
                let flags = row.InterfaceAndOperStatusFlags._bitfield;
                let (hardware, filter) = (flags & 1 != 0, flags & 2 != 0);
                if row.OperStatus.0 == 1 && !filter && looks_like_vpn(row.Type, hardware, &format!("{alias} {about}")) && !connected.contains(&alias) {
                    connected.push(alias);
                }
            }
            FreeMibTable(table as *const _);
        }
    }
    checks.push(if connected.is_empty() { check("VPN", "Not connected", State::Info) } else { check("VPN", format!("Connected: {}", connected.join(", ")), State::Good) });
}

fn restart(checks: &mut Vec<Check>) {
    let waiting = key_exists(w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WindowsUpdate\\Auto Update\\RebootRequired"))
        || key_exists(w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Component Based Servicing\\RebootPending"));
    checks.push(check("Restart waiting for updates", if waiting { "Yes" } else { "No" }, if waiting { State::Warn } else { State::Good }));
}

/// Runs every check. COM must already be started on the calling thread.
pub fn read() -> Vec<Check> {
    let mut checks = Vec::new();
    firewall(&mut checks);
    antivirus(&mut checks);
    defender(&mut checks);
    vpn(&mut checks);
    restart(&mut checks);
    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worst_check_decides_and_facts_do_not_count() {
        let good = check("a", "On", State::Good);
        let fact = check("VPN", "Not connected", State::Info);
        assert_eq!(verdict(&[good.clone(), fact.clone()]), (State::Good, 0));
        let warn = check("Restart", "Yes", State::Warn);
        assert_eq!(verdict(&[good.clone(), fact.clone(), warn.clone()]), (State::Warn, 1));
        let bad = check("Firewall", "Off", State::Bad);
        assert_eq!(verdict(&[good, fact, warn, bad.clone(), bad]), (State::Bad, 2));
    }

    #[test]
    fn old_definitions_are_flagged() {
        assert_eq!(definitions(0.4), ("Updated within the hour".to_string(), State::Good));
        assert_eq!(definitions(30.0), ("Updated 30 hours ago".to_string(), State::Good));
        assert_eq!(definitions(4.0 * 24.0).1, State::Warn);
        assert_eq!(definitions(8.0 * 24.0), ("Updated 8 days ago".to_string(), State::Bad));
    }

    #[test]
    fn vpn_adapters_are_told_from_windows_own_virtual_ones() {
        assert!(looks_like_vpn(53, false, "wg0 WireGuard Tunnel"));
        assert!(looks_like_vpn(23, false, "Work VPN"));
        assert!(!looks_like_vpn(131, false, "Teredo Tunneling Pseudo-Interface"));
        assert!(!looks_like_vpn(6, false, "vEthernet (Default Switch) Hyper-V Virtual Ethernet Adapter"));
        assert!(!looks_like_vpn(71, true, "Wi-Fi"));
        assert!(!looks_like_vpn(53, false, "Local Area Connection* 6 WAN Miniport (IP)"));
    }
}
