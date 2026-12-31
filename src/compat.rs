use crate::{Asset, Forge};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Architecture {
    X86,
    X64,
    Arm64,
}

impl Architecture {
    pub fn label(self) -> &'static str {
        match self {
            Self::X86 => "x86",
            Self::X64 => "x64",
            Self::Arm64 => "ARM64",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Device {
    pub host: Option<Architecture>,
    pub process: Option<Architecture>,
    pub guests: Vec<Architecture>,
    pub version: Option<(u32, u32, u32)>,
}

impl Device {
    pub fn description(&self) -> String {
        let ver = self.version.map_or("version unknown".into(), |(m, n, b)| {
            format!("{m}.{n} (build {b})")
        });
        let label = |x: Option<Architecture>| x.map_or("unknown", Architecture::label);
        let guests = self
            .guests
            .iter()
            .map(|x| x.label())
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "Windows {ver}  |  Host: {}  |  App: {}  |  Emulation: {}",
            label(self.host),
            label(self.process),
            if guests.is_empty() {
                "none confirmed"
            } else {
                &guests
            }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Native,
    Emulated,
    Unknown,
    Incompatible,
    Manual,
}

impl Fit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "native candidate",
            Self::Emulated => "emulation candidate",
            Self::Unknown => "compatibility unclear",
            Self::Incompatible => "incompatible label",
            Self::Manual => "manual download only",
        }
    }
}

fn tokens(name: &str) -> Vec<&str> {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|x| !x.is_empty())
        .collect()
}

pub fn architecture(name: &str) -> Option<Architecture> {
    let lower = name.to_ascii_lowercase();
    let words = tokens(&lower);
    let mut arches = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let arch = match *word {
            "arm64" | "aarch64" | "winarm64" => Some(Architecture::Arm64),
            "amd64" | "x64" | "win64" => Some(Architecture::X64),
            "x86" if words.get(i + 1) == Some(&"64") => Some(Architecture::X64),
            "x86" | "win32" | "i386" | "i686" => Some(Architecture::X86),
            "arm" | "armhf" | "armv7" | "arm32" | "arm64ec" => return None,
            _ => None,
        };
        if let Some(arch) = arch
            && !arches.contains(&arch)
        {
            arches.push(arch);
        }
    }
    if arches.len() == 1 {
        arches.first().copied()
    } else {
        None
    }
}

pub fn classify(asset: &Asset, device: &Device) -> Fit {
    let lower = asset.name.to_ascii_lowercase();
    let words = tokens(&lower);
    let has = |variants: &[&str]| words.iter().any(|word| variants.contains(word));
    if has(&[
        "linux", "macos", "darwin", "ubuntu", "android", "freebsd", "ios",
    ]) {
        return Fit::Incompatible;
    }
    if lower.ends_with(".zip")
        || lower.ends_with(".7z")
        || has(&[
            "portable",
            "standalone",
            "symbols",
            "pdb",
            "debug",
            "source",
            "sdk",
            "cli",
            "web",
            "bootstrapper",
            "patch",
            "delta",
        ])
    {
        return Fit::Manual;
    }
    if has(&[
        "win7",
        "win8",
        "win81",
        "windows7",
        "windows8",
        "windows81",
        "server",
    ]) {
        // These names are not proof of minimum or supported OS versions.
        return Fit::Manual;
    }
    let win11 = has(&["win11", "windows11"])
        || words
            .windows(2)
            .any(|w| w == ["windows", "11"] || w == ["win", "11"]);
    let win10 = has(&["win10", "windows10"])
        || words
            .windows(2)
            .any(|w| w == ["windows", "10"] || w == ["win", "10"]);
    if win11 || win10 {
        let Some((10, 0, build)) = device.version else {
            return Fit::Unknown;
        };
        if (win11 && build < 22000) || (win10 && build >= 22000) {
            return Fit::Manual;
        }
    }
    let (Some(arch), Some(host)) = (architecture(&asset.name), device.host) else {
        return Fit::Unknown;
    };
    if arch != host && !device.guests.contains(&arch) {
        return Fit::Incompatible;
    }
    let msi = lower.ends_with(".msi");
    let exe = lower.ends_with(".exe");
    if !msi && !exe {
        return Fit::Manual;
    }
    if exe
        && !(has(&["setup", "installer", "install"])
            || words
                .iter()
                .any(|w| w.ends_with("setup") || w.ends_with("installer")))
    {
        return Fit::Unknown;
    }
    if !asset.has_verification() {
        return Fit::Unknown;
    }
    if arch == host {
        Fit::Native
    } else if exe {
        Fit::Emulated
    } else {
        Fit::Manual
    }
}

/// Policy at the package action boundary. A review-only source can never
/// invoke installer staging even if an upstream resolver provides exact
/// metadata and the package name looks like a verified native match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageAction {
    Install(Fit),
    ReviewFile(Fit),
    ReviewPublisher(&'static str),
    Incompatible,
}

impl PackageAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install(fit) | Self::ReviewFile(fit) => fit.label(),
            Self::ReviewPublisher(label) => label,
            Self::Incompatible => Fit::Incompatible.label(),
        }
    }
}

pub fn package_action(forge: Forge, asset: &Asset, device: &Device) -> PackageAction {
    let fit = classify(asset, device);
    if fit == Fit::Incompatible {
        return PackageAction::Incompatible;
    }
    if forge.publisher_review().is_none() {
        return match fit {
            Fit::Native | Fit::Emulated if forge.allows_installer() => PackageAction::Install(fit),
            Fit::Native | Fit::Emulated => PackageAction::ReviewFile(Fit::Manual),
            _ => PackageAction::ReviewFile(fit),
        };
    }
    // These publisher profiles have individually named Windows variants. This
    // also covers archives (which generic installer matching treats as manual).
    // Do not infer an architecture from GIMP's universal filename or from
    // a generic forge asset that is merely a publisher-page review route.
    if !matches!(forge, Forge::Vlc | Forge::Krita | Forge::Blender) {
        return PackageAction::ReviewPublisher("publisher review only");
    }
    let label = match (architecture(&asset.name), device.host) {
        (Some(arch), Some(host)) if arch == host => "host arch label; review only",
        (Some(arch), Some(_)) if device.guests.contains(&arch) => {
            if asset.name.to_ascii_lowercase().ends_with(".msi") {
                "non-native MSI; review only"
            } else {
                "guest arch label; review only"
            }
        }
        (Some(_), Some(_)) => return PackageAction::Incompatible,
        _ => "arch unconfirmed; review only",
    };
    PackageAction::ReviewPublisher(label)
}

pub fn recommend(assets: &[Asset], device: &Device) -> Option<usize> {
    let mut native = None;
    let mut emulated = None;
    let mut multiple_native = false;
    let mut multiple_emulated = false;
    let mut unclear = false;
    for (i, asset) in assets.iter().enumerate() {
        match classify(asset, device) {
            Fit::Native => multiple_native |= native.replace(i).is_some(),
            Fit::Emulated => multiple_emulated |= emulated.replace(i).is_some(),
            Fit::Unknown => unclear = true,
            Fit::Manual
                if [".msix", ".msixbundle", ".appx", ".appxbundle"]
                    .iter()
                    .any(|ext| asset.name.to_ascii_lowercase().ends_with(ext)) =>
            {
                unclear = true
            }
            _ => (),
        }
    }
    if unclear || multiple_native {
        return None;
    }
    if native.is_some() {
        return native;
    }
    if multiple_emulated { None } else { emulated }
}

/// Reads architecture and image type, not installer requirements or trust.
pub fn pe_machine(mut input: impl std::io::Read + std::io::Seek) -> Option<Architecture> {
    use std::io::SeekFrom;
    let mut stub = [0u8; 64];
    input.read_exact(&mut stub).ok()?;
    if &stub[..2] != b"MZ" {
        return None;
    }
    let offset = u32::from_le_bytes(stub[60..64].try_into().ok()?);
    if !(64..=1024 * 1024).contains(&offset) {
        return None;
    }
    input.seek(SeekFrom::Start(offset.into())).ok()?;
    let mut header = [0u8; 26];
    input.read_exact(&mut header).ok()?;
    if &header[..4] != b"PE\0\0" {
        return None;
    }
    let word = |i| u16::from_le_bytes([header[i], header[i + 1]]);
    let flags = word(22);
    if word(20) < 2 || flags & 2 == 0 || flags & 0x2000 != 0 {
        return None;
    }
    match (word(4), word(24)) {
        (0x014c, 0x10b) => Some(Architecture::X86),
        (0x8664, 0x20b) => Some(Architecture::X64),
        (0xaa64 | 0xa64e, 0x20b) => Some(Architecture::Arm64),
        // ARM64EC and other formats are not eligible without explicit support.
        _ => None,
    }
}

pub fn msi_template(value: &str) -> Option<Architecture> {
    let (machine, _) = value.split_once(';')?;
    match machine.to_ascii_lowercase().as_str() {
        "intel" => Some(Architecture::X86),
        "x64" => Some(Architecture::X64),
        "arm64" => Some(Architecture::Arm64),
        _ => None,
    }
}
