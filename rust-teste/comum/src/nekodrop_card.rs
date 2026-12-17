//! Which Wi-Fi card this PC has, and whether NekoDrop can run AirDrop on it.
//!
//! The table mirrors NekoDrop's own card catalog (`app/service/CardCatalog.cs`,
//! v3.0.3 to v3.0.8). NekoDrop only takes cards it lists; on any other card the
//! radio cannot start, and repeated attempts only make Windows restart the
//! Wi-Fi driver. WacOS keeps AirDrop off on those cards.

use std::sync::{Mutex, OnceLock};

use crate::tr;

use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceRegistryPropertyW, DIGCF_ALLCLASSES,
    DIGCF_PRESENT, GUID_DEVCLASS_NET, HDEVINFO, SETUP_DI_REGISTRY_PROPERTY, SPDRP_DEVICEDESC,
    SPDRP_FRIENDLYNAME, SP_DEVINFO_DATA,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::SystemInformation::GetTickCount64;

/// How NekoDrop can use a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardSupport {
    /// Wi-Fi stays connected while AirDrop runs.
    Concurrent,
    /// Like `Concurrent`, but Windows Wi-Fi only stays up on 5 GHz networks.
    Concurrent5GHz,
    /// NekoDrop takes the card from Windows while AirDrop is active.
    OnDemand,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardMatch {
    pub family: &'static str,
    pub support: CardSupport,
    pub experimental: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardReport {
    /// The best card NekoDrop supports, with its Windows device name.
    pub supported: Option<(CardMatch, String)>,
    /// Wi-Fi cards found that NekoDrop does not list.
    pub unsupported: Vec<String>,
}

impl CardReport {
    pub fn is_supported(&self) -> bool {
        self.supported.is_some()
    }

    /// Why AirDrop stays off on this PC, or None when the card is supported.
    pub fn block_reason(&self) -> Option<String> {
        if self.is_supported() {
            return None;
        }
        let why = if self.unsupported.is_empty() {
            tr("Nenhuma placa Wi-Fi compatível com o NekoDrop foi encontrada.")
        } else {
            format!(
                "{} {}",
                self.unsupported.join(", "),
                tr("não está na lista de placas do NekoDrop.")
            )
        };
        Some(format!(
            "{} {}",
            why,
            tr("O AirDrop fica desligado: o NekoDrop só funciona em placas Intel AX200/AX201/AX210/AX211, Realtek RTL8852/RTL8922 e MediaTek MT792x listadas, e tentar em outras placas só faz o Windows reiniciar o driver Wi-Fi.")
        ))
    }

    /// A warning for supported cards that drop Windows Wi-Fi or are experimental.
    pub fn caveat(&self) -> Option<String> {
        let (card, name) = self.supported.as_ref()?;
        let mut parts = Vec::new();
        match card.support {
            CardSupport::OnDemand => parts.push(format!(
                "{}: {}",
                name,
                tr("o Windows mantém o Wi-Fi normalmente; o NekoDrop toma a placa só durante o AirDrop, e o Wi-Fi cai nesse tempo.")
            )),
            CardSupport::Concurrent5GHz => parts.push(format!(
                "{}: {}",
                name,
                tr("o Wi-Fi do Windows só continua conectado durante o AirDrop em redes de 5 GHz.")
            )),
            CardSupport::Concurrent => {}
        }
        if card.experimental {
            parts.push(tr("Suporte experimental do NekoDrop para esta placa."));
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

const fn m(family: &'static str, support: CardSupport, experimental: bool) -> CardMatch {
    CardMatch { family, support, experimental }
}

/// Classifies a PnP instance or hardware ID such as
/// `PCI\VEN_10EC&DEV_B852&SUBSYS_...\4&...` or `USB\VID_2357&PID_0150\...`.
pub fn classify(instance_id: &str) -> Option<CardMatch> {
    use CardSupport::*;
    let id = instance_id.to_ascii_uppercase();
    if let Some((vendor, device)) = parse_id(&id, "PCI\\VEN_", "&DEV_") {
        if vendor == "8086" && device == "E440" && !prefix_id(&id, "PCI\\VEN_8086&DEV_E440&SUBSYS_00948086") {
            return None;
        }
        return Some(match (vendor, device) {
            ("8086", "43F0" | "A0F0" | "02F0" | "06F0" | "34F0" | "3DF0" | "4DF0") => {
                m("Intel AX201 / 9560", Concurrent, false)
            }
            ("8086", "2723") => m("Intel AX200", Concurrent, false),
            ("8086", "2725" | "7A70" | "7AF0" | "51F0" | "51F1" | "54F0" | "7F70") => {
                m("Intel AX210 / AX211 / AX411", Concurrent, false)
            }
            ("8086", "7740") => m("Intel AX203", Concurrent, true),
            ("8086", "E440") => m("Intel AX211 (Panther Lake)", Concurrent, true),
            ("8086", "A840") => m("Intel BE201", Concurrent, true),
            ("8086", "7E40") => m("Intel AX211 (Meteor Lake)", Concurrent, true),
            ("8086", "272B") => m("Intel BE200", Concurrent, true),
            ("10EC", "C852") => m("Realtek RTL8852CE", OnDemand, false),
            ("10EC", "C822") => m("Realtek RTL8822CE", OnDemand, true),
            ("10EC", "B852" | "B85B") => m("Realtek RTL8852BE", OnDemand, false),
            ("10EC", "8922") => m("Realtek RTL8922AE", OnDemand, false),
            ("14C3", "7902") => m("MediaTek MT7902", Concurrent5GHz, false),
            ("14C3", "7925" | "0717") => m("MediaTek MT7925", Concurrent5GHz, false),
            ("14C3", "7922" | "0616") => m("MediaTek MT7922", Concurrent5GHz, false),
            ("14C3", "7927" | "6639" | "0738") => m("MediaTek MT7927", OnDemand, true),
            ("14C3", "7961" | "0608") => m("MediaTek MT7921", OnDemand, false),
            _ => return None,
        });
    }
    if let Some((vendor, product)) = parse_id(&id, "USB\\VID_", "&PID_") {
        if (vendor, product) == ("2357", "0150") {
            return Some(m("TP-Link RTL8832CU (USB)", OnDemand, true));
        }
    }
    None
}

/// Reads two 4-hex-digit fields; the second must end at '&', '\' or the end,
/// so `DEV_43F01` is not `DEV_43F0` (same rule as NekoDrop's parser).
fn parse_id<'a>(id: &'a str, head: &str, mid: &str) -> Option<(&'a str, &'a str)> {
    let rest = id.strip_prefix(head)?;
    let vendor = rest.get(..4)?;
    let rest = rest.get(4..)?.strip_prefix(mid)?;
    let device = rest.get(..4)?;
    let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    if !hex(vendor) || !hex(device) || !matches!(rest.as_bytes().get(4), None | Some(b'&' | b'\\')) {
        return None;
    }
    Some((vendor, device))
}

fn prefix_id(id: &str, prefix: &str) -> bool {
    id.starts_with(prefix) && matches!(id.as_bytes().get(prefix.len()), None | Some(b'&' | b'\\'))
}

fn rank(card: &CardMatch) -> u8 {
    match (card.support, card.experimental) {
        (CardSupport::Concurrent, false) => 0,
        (CardSupport::Concurrent5GHz, false) => 1,
        (CardSupport::OnDemand, false) => 2,
        (CardSupport::Concurrent | CardSupport::Concurrent5GHz, true) => 3,
        (CardSupport::OnDemand, true) => 4,
    }
}

fn looks_wireless(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["wi-fi", "wifi", "wireless", "wlan", "802.11"].iter().any(|k| n.contains(k))
}

struct DevInfo(HDEVINFO);

impl Drop for DevInfo {
    fn drop(&mut self) {
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

impl DevInfo {
    fn open(net_only: bool) -> Option<Self> {
        let (class, flags) = if net_only {
            (Some(&GUID_DEVCLASS_NET as *const _), DIGCF_PRESENT)
        } else {
            (None, DIGCF_PRESENT | DIGCF_ALLCLASSES)
        };
        unsafe { SetupDiGetClassDevsW(class, PCWSTR::null(), HWND::default(), flags).ok().map(Self) }
    }

    fn for_each(&self, mut f: impl FnMut(&str, &dyn Fn() -> String)) {
        for i in 0.. {
            let mut data = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if unsafe { SetupDiEnumDeviceInfo(self.0, i, &mut data) }.is_err() {
                break;
            }
            let mut buf = [0u16; 512];
            let mut need = 0u32;
            if unsafe { SetupDiGetDeviceInstanceIdW(self.0, &data, Some(&mut buf), Some(&mut need)) }.is_err() {
                continue;
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let id = String::from_utf16_lossy(&buf[..len]);
            let name = || {
                self.property(&data, SPDRP_FRIENDLYNAME)
                    .or_else(|| self.property(&data, SPDRP_DEVICEDESC))
                    .unwrap_or_default()
            };
            f(&id, &name);
        }
    }

    fn property(&self, data: &SP_DEVINFO_DATA, prop: SETUP_DI_REGISTRY_PROPERTY) -> Option<String> {
        let mut bytes = [0u8; 512];
        unsafe { SetupDiGetDeviceRegistryPropertyW(self.0, data, prop, None, Some(&mut bytes), None) }.ok()?;
        let wide: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .take_while(|&c| c != 0)
            .collect();
        let s = String::from_utf16_lossy(&wide).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

fn scan() -> CardReport {
    let mut report = CardReport::default();
    // All classes: while NekoDrop holds a card, its proxy driver may move it out
    // of the Net class, but the PCI/USB instance ID stays the same.
    if let Some(devs) = DevInfo::open(false) {
        devs.for_each(|id, name| {
            if !(id.starts_with("PCI\\") || id.starts_with("USB\\") || id.starts_with("pci\\") || id.starts_with("usb\\")) {
                return;
            }
            if let Some(card) = classify(id) {
                let better = report.supported.as_ref().map_or(true, |(cur, _)| rank(&card) < rank(cur));
                if better {
                    let n = name();
                    report.supported = Some((card.clone(), if n.is_empty() { card.family.to_string() } else { n }));
                }
            }
        });
    }
    if let Some(devs) = DevInfo::open(true) {
        devs.for_each(|id, name| {
            let up = id.to_ascii_uppercase();
            if !(up.starts_with("PCI\\") || up.starts_with("USB\\")) || classify(&up).is_some() {
                return;
            }
            let n = name();
            if looks_wireless(&n) && !report.unsupported.contains(&n) {
                report.unsupported.push(n);
            }
        });
    }
    report
}

/// The card report, rescanned at most every 5 min (cards rarely change).
pub fn detect() -> CardReport {
    static CACHE: OnceLock<Mutex<Option<(u64, CardReport)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let now = unsafe { GetTickCount64() };
    if let Ok(g) = cache.lock() {
        if let Some((at, ref r)) = *g {
            if now.saturating_sub(at) < 300_000 {
                return r.clone();
            }
        }
    }
    let r = scan();
    if let Ok(mut g) = cache.lock() {
        *g = Some((now, r.clone()));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_catalog_cards() {
        let rtl = classify(r"PCI\VEN_10EC&DEV_B852&SUBSYS_B85217AA&REV_00\4&1A2B3C&0&00E1").unwrap();
        assert_eq!(rtl.support, CardSupport::OnDemand);
        assert!(!rtl.experimental);
        let ax = classify(r"pci\ven_8086&dev_2725&subsys_00248086&rev_1a\4&2").unwrap();
        assert_eq!(ax.support, CardSupport::Concurrent);
        let mt = classify(r"PCI\VEN_14C3&DEV_0616&SUBSYS_E61614C3").unwrap();
        assert_eq!(mt.support, CardSupport::Concurrent5GHz);
        let usb = classify(r"USB\VID_2357&PID_0150\00e04c000001").unwrap();
        assert!(usb.experimental);
    }

    #[test]
    fn rejects_unlisted_and_lookalike_ids() {
        assert!(classify(r"PCI\VEN_168C&DEV_003E&SUBSYS_080711AD").is_none());
        assert!(classify(r"PCI\VEN_8086&DEV_43F01").is_none());
        assert!(classify(r"PCI\VEN_10EC&DEV_8168&SUBSYS_86771043").is_none());
        assert!(classify(r"USB\VID_2357&PID_0151\x").is_none());
        assert!(classify(r"ACPI\VEN_8086&DEV_2725").is_none());
    }

    #[test]
    fn e440_needs_its_subsystem() {
        assert!(classify(r"PCI\VEN_8086&DEV_E440&SUBSYS_00948086&REV_00").is_some());
        assert!(classify(r"PCI\VEN_8086&DEV_E440&SUBSYS_00908086&REV_00").is_none());
        assert!(classify(r"PCI\VEN_8086&DEV_E440").is_none());
    }

    #[test]
    fn prefers_concurrent_over_on_demand() {
        let a = classify(r"PCI\VEN_8086&DEV_2723").unwrap();
        let b = classify(r"PCI\VEN_10EC&DEV_C852").unwrap();
        assert!(rank(&a) < rank(&b));
    }
}
