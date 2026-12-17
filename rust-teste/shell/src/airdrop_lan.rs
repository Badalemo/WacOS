//! Same-LAN sharing processes used by the AirDrop radar.

use std::mem::MaybeUninit;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use comum::nekodrop::{EngineConfig, EngineEvent, EngineProcess};
use comum::windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
use comum::windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
    GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
    IP_ADAPTER_ADDRESSES_LH,
};
use comum::windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use comum::windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    QuickShare,
    LocalSend,
}

impl Kind {
    const ALL: [Self; 2] = [Self::QuickShare, Self::LocalSend];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::QuickShare => "Quick Share",
            Self::LocalSend => "LocalSend",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Self::QuickShare => "quickshare:",
            Self::LocalSend => "localsend:",
        }
    }

    pub(super) fn qualify(self, id: &mut String) {
        id.insert_str(0, self.prefix());
    }

    pub(super) fn split(id: &str) -> Option<(Self, &str)> {
        Self::ALL
            .into_iter()
            .find_map(|kind| id.strip_prefix(kind.prefix()).map(|id| (kind, id)))
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Profile {
    runtime: PathBuf,
    addresses: Vec<Ipv4Addr>,
    name: String,
    folder: String,
}

impl Profile {
    pub(super) fn detect(runtime: &Path, cfg: &EngineConfig) -> Option<Self> {
        let addresses = active_addresses();
        if addresses.is_empty() {
            return None;
        }
        Some(Self {
            runtime: sharing_runtime(runtime),
            addresses,
            name: cfg.device_name.clone(),
            folder: cfg.save_folder.clone(),
        })
    }

    fn start(&self, kind: Kind) -> Result<Worker, String> {
        let python = self.runtime.join("python").join("python.exe");
        if !python.is_file() {
            // NekoDrop 3.0.5+ ships native workers and no bundled Python.
            return Err(comum::tr(
                "precisa do Python incluído no NekoDrop 3.0.4 ou anterior; o NekoDrop 3.0.5 e mais novos não trazem Python",
            ));
        }
        let mut cmd = Command::new(python);
        cmd.arg("-u");
        let mut bootstrap = None;
        match kind {
            Kind::QuickShare => {
                let bridge = self.runtime.join("quickshare").join("quickshare-bridge.py");
                if !bridge.is_file() {
                    return Err("missing Quick Share worker in NekoDrop".into());
                }
                cmd.arg(bridge);
            }
            Kind::LocalSend => {
                let script = include_bytes!("airdrop_localsend.py");
                let loader = format!(
                    "import sys;exec(compile(sys.stdin.buffer.read({}), 'wacos-localsend', 'exec'))",
                    script.len()
                );
                cmd.arg("-c")
                    .arg(loader)
                    .arg("--runtime")
                    .arg(&self.runtime);
                bootstrap = Some(script.as_slice());
            }
        }
        cmd.env("PYTHONIOENCODING", "utf-8")
            .arg("--name")
            .arg(&self.name)
            .arg("--folder")
            .arg(&self.folder);
        for address in &self.addresses {
            cmd.arg("--address").arg(address.to_string());
        }
        let unavailable = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&unavailable);
        let process = EngineProcess::start_worker(
            cmd,
            move |ev| {
                if matches!(&ev, EngineEvent::Log { line } if line.contains("Quick Share worker listening (LAN=none"))
                {
                    flag.store(true, Ordering::Release);
                }
                super::on_lan_event(kind, ev);
            },
            move || super::on_lan_exit(kind),
        )?;
        if bootstrap.is_some_and(|script| !process.write_bootstrap(script)) {
            return Err("could not load the LocalSend worker".into());
        }
        Ok(Worker {
            process,
            unavailable,
        })
    }
}

fn sharing_runtime(runtime: &Path) -> PathBuf {
    if runtime
        .join("quickshare")
        .join("quickshare-bridge.py")
        .is_file()
    {
        return runtime.to_owned();
    }
    comum::nekodrop::find_exe()
        .map(PathBuf::from)
        .and_then(|exe| exe.parent().map(Path::to_owned))
        .filter(|root| {
            root.join("quickshare")
                .join("quickshare-bridge.py")
                .is_file()
        })
        .unwrap_or_else(|| runtime.to_owned())
}

#[derive(Default)]
pub(super) struct Runtime {
    profile: Option<Profile>,
    workers: [Option<Worker>; 2],
    retry_at: [u64; 2],
}

struct Worker {
    process: EngineProcess,
    unavailable: Arc<AtomicBool>,
}

impl Runtime {
    pub(super) fn engine(&self, kind: Kind) -> Option<&EngineProcess> {
        self.workers[kind as usize]
            .as_ref()
            .map(|worker| &worker.process)
    }

    pub(super) fn sync(&mut self, desired: Option<Profile>, now: u64) {
        if self.profile != desired {
            self.workers = [None, None];
            self.retry_at = [0; 2];
            self.profile = desired;
        }
        let Some(profile) = self.profile.as_ref() else {
            return;
        };
        for kind in Kind::ALL {
            let i = kind as usize;
            if now < self.retry_at[i]
                || self.workers[i].as_ref().is_some_and(|worker| {
                    !worker.unavailable.load(Ordering::Acquire) && worker.process.is_alive()
                })
            {
                continue;
            }
            self.workers[i] = None;
            self.retry_at[i] = now.saturating_add(15_000);
            match profile.start(kind) {
                Ok(worker) => {
                    let _ = worker.process.look(true);
                    self.workers[i] = Some(worker);
                }
                Err(error) => super::report_lan_error(kind, &error),
            }
        }
    }

    pub(super) fn refresh(&self) {
        for worker in self.workers.iter().flatten() {
            let _ = worker.process.look(false);
            let _ = worker.process.look(true);
        }
    }

    pub(super) fn stop_until(&mut self, deadline: std::time::Instant) {
        for mut worker in self.workers.iter_mut().filter_map(Option::take) {
            worker.process.stop_until(deadline);
        }
        self.profile = None;
        self.retry_at = [0; 2];
    }
}

fn active_addresses() -> Vec<Ipv4Addr> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;
    let mut bytes = 15_000u32;
    let mut addresses = Vec::new();
    for _ in 0..3 {
        let mut storage = Vec::<MaybeUninit<IP_ADAPTER_ADDRESSES_LH>>::with_capacity(
            (bytes as usize).div_ceil(std::mem::size_of::<IP_ADAPTER_ADDRESSES_LH>()),
        );
        let mut adapter = storage.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // The API writes initialized, aligned records and links into this buffer.
        let result = unsafe {
            GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(adapter), &mut bytes)
        };
        if result == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if result != NO_ERROR.0 {
            break;
        }
        unsafe {
            while let Some(a) = adapter.as_ref() {
                adapter = a.Next;
                if a.OperStatus != IfOperStatusUp
                    || a.FirstGatewayAddress.is_null()
                    || !matches!(a.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
                {
                    continue;
                }
                let mut unicast = a.FirstUnicastAddress;
                while let Some(u) = unicast.as_ref() {
                    unicast = u.Next;
                    let socket = &u.Address;
                    if socket.iSockaddrLength < std::mem::size_of::<SOCKADDR_IN>() as i32 {
                        continue;
                    }
                    let Some(s) = socket.lpSockaddr.cast::<SOCKADDR_IN>().as_ref() else {
                        continue;
                    };
                    if s.sin_family == AF_INET {
                        let ip = Ipv4Addr::from(s.sin_addr.S_un.S_addr.to_ne_bytes());
                        if !ip.is_loopback() && !ip.is_unspecified() {
                            addresses.push(ip);
                        }
                    }
                }
            }
        }
        addresses.sort_unstable();
        addresses.dedup();
        break;
    }
    addresses
}
