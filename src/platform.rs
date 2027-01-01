use obtainium_windows::{
    Asset, Forge, InstalledApp, InstalledIdentity,
    compat::{
        Architecture, Device, PackageAction, architecture, msi_template, package_action, pe_machine,
    },
    download::{fetch_verified, verify_stream},
    installed::{
        MSI_FAMILY_PREFIX, MSIX_FAMILY_PREFIX, msi_upgrade_code, msix_family_name,
        msix_package_version,
    },
};
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{Seek, SeekFrom, sink},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW,
        MoveFileW, VS_FIXEDFILEINFO, VerQueryValueW,
    },
    Storage::Packaging::Appx::GetPackagesByPackageFamily,
    System::{
        ApplicationInstallationAndServicing::*, Registry::*, Threading::CreateMutexW,
        WindowsProgramming::DRIVE_FIXED,
    },
};

unsafe extern "C" {
    fn obtainium_device(info: *mut u32);
    fn obtainium_open_attachment(owner: HWND, path: *const u16, source: *const u16) -> i32;
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

pub fn device() -> Device {
    let mut info = [0; 6];
    unsafe { obtainium_device(info.as_mut_ptr()) };
    let arch = |n| match n {
        0x014c => Some(Architecture::X86),
        0x8664 => Some(Architecture::X64),
        0xaa64 => Some(Architecture::Arm64),
        _ => None,
    };
    Device {
        host: arch(info[0]),
        process: arch(info[1]),
        guests: [(1, Architecture::X86), (2, Architecture::X64)]
            .into_iter()
            .filter_map(|(bit, a)| (info[2] & bit != 0).then_some(a))
            .collect(),
        version: (info[3] != 0).then_some((info[3], info[4], info[5])),
    }
}

const UNINSTALL: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
fn open(root: HKEY, name: &[u16], access: u32) -> Option<Key> {
    let mut key = null_mut();
    (unsafe { RegOpenKeyExW(root, name.as_ptr(), 0, access, &mut key) } == ERROR_SUCCESS)
        .then(|| Key(key))
}

fn text(key: &Key, label: &str) -> String {
    let mut value = [0u16; 1024];
    let mut size = (value.len() * 2) as u32;
    let result = unsafe {
        RegGetValueW(
            key.0,
            null(),
            wide(label).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if result != ERROR_SUCCESS || !size.is_multiple_of(2) || size as usize > value.len() * 2 {
        return String::new();
    }
    let value = &value[..(size / 2) as usize];
    let value = &value[..value.iter().position(|n| *n == 0).unwrap_or(value.len())];
    let result = String::from_utf16_lossy(value);
    if result
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return String::new();
    }
    result
}

fn hidden(key: &Key) -> bool {
    let mut value = 0u32;
    let mut size = 4;
    let result = unsafe {
        RegGetValueW(
            key.0,
            null(),
            wide("SystemComponent").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    result == ERROR_SUCCESS && value != 0
}

pub fn installed_apps(device: &Device) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    let mut views = vec![
        (HKEY_CURRENT_USER, "user", 0),
        (HKEY_LOCAL_MACHINE, "machine64", KEY_WOW64_64KEY),
    ];
    if device.host.is_some_and(|host| host != Architecture::X86) {
        views.push((HKEY_LOCAL_MACHINE, "machine32", KEY_WOW64_32KEY));
    }
    for (root, scope, view) in views {
        let Some(list) = open(root, &wide(UNINSTALL), KEY_ENUMERATE_SUB_KEYS | view) else {
            continue;
        };
        for i in 0..8192 {
            let mut name = [0u16; 256];
            let mut size = name.len() as u32;
            let result = unsafe {
                RegEnumKeyExW(
                    list.0,
                    i,
                    name.as_mut_ptr(),
                    &mut size,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }
            if result != ERROR_SUCCESS || size == 0 || size as usize >= name.len() {
                continue;
            }
            let Some(item) = open(list.0, &name[..=size as usize], KEY_QUERY_VALUE | view) else {
                continue;
            };
            if hidden(&item) {
                continue;
            }
            let title = text(&item, "DisplayName");
            if title.is_empty() {
                continue;
            }
            let Ok(key) = String::from_utf16(&name[..size as usize]) else {
                continue;
            };
            apps.push(InstalledApp {
                identity: InstalledIdentity {
                    id: format!("{scope}:{key}"),
                    name: title,
                    publisher: text(&item, "Publisher"),
                },
                version: text(&item, "DisplayVersion"),
            });
        }
    }
    apps.sort_by_cached_key(|app| app.identity.name.to_lowercase());
    apps
}

fn msi_installed_property(
    product: &[u16],
    context: MSIINSTALLCONTEXT,
    name: &str,
) -> Option<String> {
    let mut result = [0u16; 1024];
    let mut len = result.len() as u32;
    let status = unsafe {
        MsiGetProductInfoExW(
            product.as_ptr(),
            null(),
            context,
            wide(name).as_ptr(),
            result.as_mut_ptr(),
            &mut len,
        )
    };
    if status != ERROR_SUCCESS || len as usize >= result.len() {
        return None;
    }
    let text = String::from_utf16(&result[..len as usize]).ok()?;
    (!text.trim().is_empty()
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }))
    .then_some(text)
}

pub fn msi_family(input: &str) -> Result<InstalledApp, String> {
    let id = msi_upgrade_code(input)
        .ok_or("Enter the publisher's MSI UpgradeCode GUID, not a ProductCode.")?;
    let upgrade = wide(&id);
    let mut found = None;
    let mut seen = std::collections::HashSet::new();
    let unavailable =
        "Windows Installer could not verify a unique installed product for this MSI family.";
    for i in 0..=32 {
        let mut product = [0u16; 39];
        match unsafe { MsiEnumRelatedProductsW(upgrade.as_ptr(), 0, i, product.as_mut_ptr()) } {
            ERROR_NO_MORE_ITEMS => {
                return found
                    .ok_or_else(|| "No installed product found for this MSI UpgradeCode.".into());
            }
            ERROR_SUCCESS if i < 32 => (),
            _ => return Err(unavailable.into()),
        }
        if product[38] != 0 || !seen.insert(product) {
            return Err(unavailable.into());
        }
        for j in 0..=3 {
            let mut context = 0;
            match unsafe {
                MsiEnumProductsExW(
                    product.as_ptr(),
                    null(),
                    MSIINSTALLCONTEXT_ALL as u32,
                    j,
                    null_mut(),
                    &mut context,
                    null_mut(),
                    null_mut(),
                )
            } {
                ERROR_NO_MORE_ITEMS => break,
                ERROR_SUCCESS if j < 3 => (),
                _ => return Err(unavailable.into()),
            }
            match msi_installed_property(&product, context, "State").as_deref() {
                Some("1") => continue,
                Some("5") => (),
                _ => return Err(unavailable.into()),
            }
            if found.is_some() {
                return Err("More than one installed product matches this MSI family. Use the exact Windows entry instead.".into());
            }
            let scope = match context {
                MSIINSTALLCONTEXT_MACHINE => "machine",
                MSIINSTALLCONTEXT_USERMANAGED => "current-user-managed",
                MSIINSTALLCONTEXT_USERUNMANAGED => "current-user",
                _ => return Err(unavailable.into()),
            };
            let version =
                msi_installed_property(&product, context, "VersionString").ok_or(unavailable)?;
            let name = msi_installed_property(&product, context, "InstalledProductName")
                .ok_or(unavailable)?;
            let publisher =
                msi_installed_property(&product, context, "Publisher").ok_or(unavailable)?;
            found = Some(InstalledApp {
                identity: InstalledIdentity {
                    id: format!("{MSI_FAMILY_PREFIX}{id}:{scope}"),
                    name,
                    publisher,
                },
                version,
            });
        }
    }
    Err(unavailable.into())
}

pub fn msix_family(input: &str) -> Result<InstalledApp, String> {
    let family = msix_family_name(input)
        .ok_or("Enter the exact MSIX package family name, including the publisher ID.")?;
    let key = wide(&family);
    let mut n = 0u32;
    let mut len = 0u32;
    let unavailable = "Windows could not read a unique installed app for this MSIX package family.";
    let first = unsafe {
        GetPackagesByPackageFamily(key.as_ptr(), &mut n, null_mut(), &mut len, null_mut())
    };
    if first == ERROR_SUCCESS && n == 0 {
        return Err("No app in this MSIX package family is installed for the current user.".into());
    }
    if first != ERROR_INSUFFICIENT_BUFFER || !(1..=64).contains(&n) || len == 0 || len > 16384 {
        return Err(unavailable.into());
    }
    let mut names = vec![null_mut(); n as usize];
    let mut buffer = vec![0u16; len as usize];
    let status = unsafe {
        GetPackagesByPackageFamily(
            key.as_ptr(),
            &mut n,
            names.as_mut_ptr(),
            &mut len,
            buffer.as_mut_ptr(),
        )
    };
    if status != ERROR_SUCCESS || n as usize > names.len() || len as usize > buffer.len() {
        return Err(unavailable.into());
    }
    let mut result = None;
    for &full_name in &names[..n as usize] {
        let offset = (full_name as usize)
            .checked_sub(buffer.as_ptr() as usize)
            .filter(|x| x.is_multiple_of(2))
            .map(|x| x / 2)
            .ok_or(unavailable)?;
        let tail = buffer.get(offset..len as usize).ok_or(unavailable)?;
        let count = tail.iter().position(|c| *c == 0).ok_or(unavailable)?;
        let text = String::from_utf16(&tail[..count]).map_err(|_| unavailable)?;
        let (name, version, publisher, main) =
            msix_package_version(&family, &text).ok_or(unavailable)?;
        if !main {
            continue;
        }
        if result.is_some() {
            return Err("More than one main package matches this MSIX family. No installed version was selected.".into());
        }
        result = Some(InstalledApp {
            identity: InstalledIdentity {
                id: format!("{MSIX_FAMILY_PREFIX}{name}_{publisher}"),
                name,
                publisher,
            },
            version,
        });
    }
    result.ok_or_else(|| {
        "No main app in this MSIX package family is installed for the current user.".into()
    })
}

pub const PORTABLE_PREFIX: &str = "portable:";

pub fn portable_app(path: &Path) -> Result<InstalledApp, String> {
    let unavailable = || "Could not read a version from the selected local executable.".to_string();
    let mut parts = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) = (parts.next(), parts.next())
    else {
        return Err("Choose an executable on a local fixed drive.".into());
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return Err(
            "Choose an executable on a local fixed drive, not a network or device path.".into(),
        );
    };
    let mut local = PathBuf::from(format!("{}:\\", char::from(letter.to_ascii_uppercase())));
    if unsafe { GetDriveTypeW(wide(&local).as_ptr()) } != DRIVE_FIXED {
        return Err("Choose an executable on a local fixed drive.".into());
    }
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(unavailable());
        };
        let value = name.to_str().ok_or_else(unavailable)?;
        if value.is_empty()
            || value.ends_with([' ', '.'])
            || value.contains([':', '*', '?', '"', '<', '>', '|'])
            || value.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return Err(unavailable());
        }
        local.push(name);
        let metadata = std::fs::symlink_metadata(&local).map_err(|_| unavailable())?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(
                "Choose the executable itself, not a redirected or linked location.".into(),
            );
        }
    }
    if !local
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        || !local.is_file()
    {
        return Err("Choose an existing .exe file.".into());
    }
    let file = wide(&local);
    let mut handle = 0;
    let size = unsafe { GetFileVersionInfoSizeW(file.as_ptr(), &mut handle) };
    if size == 0 || size > 4 * 1024 * 1024 {
        return Err(unavailable());
    }
    let mut data = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(file.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return Err(unavailable());
    }
    let mut value = null_mut();
    let mut length = 0u32;
    if unsafe {
        VerQueryValueW(
            data.as_ptr().cast(),
            wide("\\").as_ptr(),
            &mut value,
            &mut length,
        )
    } == 0
        || length < std::mem::size_of::<VS_FIXEDFILEINFO>() as u32
        || (value as usize)
            .checked_sub(data.as_ptr() as usize)
            .is_none_or(|offset| {
                offset
                    > data
                        .len()
                        .saturating_sub(std::mem::size_of::<VS_FIXEDFILEINFO>())
            })
        || data.len() < std::mem::size_of::<VS_FIXEDFILEINFO>()
    {
        return Err(unavailable());
    }
    let info = unsafe { value.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    if info.dwSignature != 0xfeef04bd {
        return Err(unavailable());
    }
    let version = format!(
        "{}.{}.{}.{}",
        info.dwFileVersionMS >> 16,
        info.dwFileVersionMS & 65535,
        info.dwFileVersionLS >> 16,
        info.dwFileVersionLS & 65535
    );
    let Some(name) = local.file_name().and_then(OsStr::to_str) else {
        return Err(unavailable());
    };
    let Some(local_text) = local.to_str() else {
        return Err(unavailable());
    };
    Ok(InstalledApp {
        identity: InstalledIdentity {
            id: format!("{PORTABLE_PREFIX}{local_text}"),
            name: name.into(),
            publisher: String::new(),
        },
        version,
    })
}

pub struct Staged {
    // Drop the guard before StagingArea tries removing its files.
    _read_guard: File,
    area: StagingArea,
    source: String,
}

struct StagingArea {
    folder: PathBuf,
    path: PathBuf,
    partial: PathBuf,
    owns_partial: bool,
    owns_final: bool,
    submitted: bool,
}

impl Drop for StagingArea {
    fn drop(&mut self) {
        if self.submitted {
            return;
        }
        let plain_dir = |path: &Path| {
            std::fs::symlink_metadata(path).is_ok_and(|m| {
                m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            })
        };
        // Best effort only. Never traverse obvious redirected staging folders,
        // recursively remove contents, or sweep someone else's attempt.
        if self.folder.parent().is_some_and(plain_dir) && plain_dir(&self.folder) {
            if self.owns_partial {
                let _ = std::fs::remove_file(&self.partial);
            }
            if self.owns_final {
                let _ = std::fs::remove_file(&self.path);
            }
            let _ = std::fs::remove_dir(&self.folder);
        }
    }
}

fn msi_machine(path: &Path) -> Option<Architecture> {
    let mut summary = 0;
    let opening = unsafe { MsiGetSummaryInformationW(0, wide(path).as_ptr(), 0, &mut summary) };
    if opening != ERROR_SUCCESS || summary == 0 {
        return None;
    }
    let mut value = [0u16; 256];
    let mut size = value.len() as u32;
    let mut datatype = 0;
    // Summary Information property 7 (Template) contains the platform.
    let read = unsafe {
        MsiSummaryInfoGetPropertyW(
            summary,
            PID_TEMPLATE,
            &mut datatype,
            null_mut(),
            null_mut(),
            value.as_mut_ptr(),
            &mut size,
        )
    };
    unsafe {
        MsiCloseHandle(summary);
    }
    if read != ERROR_SUCCESS || size as usize >= value.len() {
        return None;
    }
    msi_template(&String::from_utf16(&value[..size as usize]).ok()?)
}

pub fn stage(root: &Path, forge: Forge, asset: &Asset, device: &Device) -> Result<Staged, String> {
    stage_with_download(root, forge, asset, device, |asset, file| {
        fetch_verified(asset, file)
    })
}

fn stage_with_download(
    root: &Path,
    forge: Forge,
    asset: &Asset,
    device: &Device,
    fetch: impl FnOnce(&Asset, &mut File) -> Result<(), String>,
) -> Result<Staged, String> {
    if !matches!(
        package_action(forge, asset, device),
        PackageAction::Install(_)
    ) {
        return Err("Compatibility is not confirmed for an in-app handoff.".into());
    }
    let lower = asset.name.to_ascii_lowercase();
    let extension = if lower.ends_with(".exe") {
        "exe"
    } else if lower.ends_with(".msi") {
        "msi"
    } else {
        return Err("Unsupported installer format.".into());
    };
    // Use the publisher filename (including extension) for the Windows prompt,
    // but never for directory selection. The single component was URL validated.
    let name = asset.name.rsplit_once('.').unwrap_or_default().0;
    if name.is_empty()
        || !name.is_ascii()
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+- ".contains(&c))
        || !name
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        return Err("This package filename cannot be staged safely; nothing was opened.".into());
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && (b'1'..=b'9').contains(&stem.as_bytes()[3]))
    {
        return Err("This package uses a reserved Windows filename.".into());
    }
    let mut random = [0u8; 16];
    getrandom::fill(&mut random)
        .map_err(|_| "Windows could not create a unique staging location.")?;
    let parent = root.join("InstallerStaging");
    std::fs::create_dir_all(&parent).map_err(|_| "Could not make the installer staging folder.")?;
    let local = random
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let folder = parent.join(local);
    std::fs::create_dir(&folder).map_err(|_| "Could not create an exclusive staging folder.")?;
    let mut area = StagingArea {
        path: folder.join(format!("{name}.{extension}")),
        partial: folder.join("obtainium-download.part"),
        folder,
        owns_partial: false,
        owns_final: false,
        submitted: false,
    };
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(&area.partial)
        .map_err(|_| "Could not create the staged installer.")?;
    area.owns_partial = true;
    fetch(asset, &mut file)?;
    file.sync_all()
        .map_err(|_| "Could not save the verified download.")?;
    drop(file);
    // The final path must not already exist, even inside a new directory.
    if unsafe { MoveFileW(wide(&area.partial).as_ptr(), wide(&area.path).as_ptr()) } == 0 {
        return Err("Could not stage the verified installer.".into());
    }
    area.owns_partial = false;
    area.owns_final = true;
    let mut guard = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&area.path)
        .map_err(|_| "Could not lock the verified download against changes.")?;
    // Verify the bytes actually held by this handle, not just the
    // previous stream. Closing the writer and renaming precedes opening
    // it read-only; never treat that transition as proof of identity.
    let expected = asset
        .sha256
        .as_ref()
        .ok_or("Missing verified package digest.")?;
    verify_stream(&mut guard, sink(), asset.size, expected)
        .map_err(|_| "The staged file did not match the verified download; nothing was opened.")?;
    guard
        .seek(SeekFrom::Start(0))
        .map_err(|_| "Could not read the verified installer header.")?;
    let matches_pc = if extension == "msi" {
        msi_machine(&area.path).is_some_and(|arch| {
            Some(arch) == device.host && Some(arch) == architecture(&asset.name)
        })
    } else {
        // Some x64/ARM64 installers use an x86 bootstrapper. Check that
        // Windows supports the bootstrapper, leaving payload prerequisites
        // to the publisher's installer instead of asserting binary parity.
        let label = architecture(&asset.name);
        pe_machine(&guard).is_some_and(|arch| {
            (Some(arch) == label || arch == Architecture::X86)
                && (Some(arch) == device.host || device.guests.contains(&arch))
        })
    };
    if !matches_pc {
        return Err(
            "The installer's Windows architecture could not be verified; nothing was opened."
                .into(),
        );
    }
    Ok(Staged {
        _read_guard: guard,
        area,
        source: asset.url.to_string(),
    })
}

pub fn handoff(owner: HWND, staged: Staged) -> &'static str {
    // Only a confirmed, verified and locally staged asset reaches this path.
    let result = unsafe {
        obtainium_open_attachment(
            owner,
            wide(&staged.area.path).as_ptr(),
            wide(&staged.source).as_ptr(),
        )
    };
    finish_handoff(staged, result)
}

fn finish_handoff(mut staged: Staged, result: i32) -> &'static str {
    match result {
        0 => {
            // Windows accepted the handoff; the interactive process may
            // still need the file. Never delete it as an abandoned attempt.
            staged.area.submitted = true;
            "Installer handed to Windows. Follow its prompts, then refresh the installed version."
        }
        2 => "Windows attachment policy blocked this package. Nothing was opened.",
        3 => "Windows did not open the installer. It may have been blocked or cancelled.",
        _ => "Windows download protections were unavailable. Nothing was opened.",
    }
}

/// One check at a time in this Windows session. `None` means another is active.
pub fn with_check_lock<T>(work: impl FnOnce() -> Result<T, String>) -> Result<Option<T>, String> {
    let mutex = unsafe {
        CreateMutexW(
            null(),
            0,
            wide("Local\\ObtainiumNativeBackgroundCheck").as_ptr(),
        )
    };
    if mutex.is_null() {
        return Err("Could not open the Windows lock for background checks.".into());
    }
    let already_active = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let result = if already_active {
        Ok(None)
    } else {
        work().map(Some)
    };
    unsafe {
        CloseHandle(mutex);
    }
    result
}

pub fn background_check(
    root: &Path,
) -> Result<Option<obtainium_windows::background::Snapshot>, String> {
    with_check_lock(|| obtainium_windows::background::run_headless(root))
}

fn data_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|root| PathBuf::from(root).join("ObtainiumNative"))
}

pub fn run_background() -> i32 {
    data_root().map_or(1, |root| i32::from(background_check(&root).is_err()))
}

/// The entry a scheduled task would use. Saved consent and the local guards
/// decide whether any publisher is asked.
pub fn run_scheduled() -> i32 {
    use obtainium_windows::periodic::{guards, worker};
    let Some(root) = data_root() else {
        return 1;
    };
    let start = std::time::Instant::now();
    let result = with_check_lock(|| {
        worker::run_scheduled(
            &root,
            || worker::Sample {
                conditions: guards::sample_windows().conditions(false),
                unix_seconds: obtainium_windows::background::now(),
                monotonic: start.elapsed(),
            },
            |app| {
                use obtainium_windows::{periodic::runner::Probe, rate_limit};
                rate_limit::clear();
                let checked =
                    obtainium_windows::source_policy::latest_checked(&app.repo, &app.options);
                match checked {
                    Ok(checked) if checked.license.is_some() => Probe::Tag(checked.tag.clone()),
                    // A limit also explains a license that could not be read.
                    other => match rate_limit::take() {
                        Some(retry_after_seconds) => Probe::Temporary {
                            retry_after_seconds,
                        },
                        None => Probe::SourceError(other.err().unwrap_or_else(|| {
                            "No recognized upstream FOSS license evidence for this release.".into()
                        })),
                    },
                }
            },
            obtainium_windows::github_metadata::send_public,
        )
    });
    i32::from(result.is_err())
}

#[cfg(test)]
mod acceptance_fixtures {
    use super::*;

    #[test]
    #[ignore = "explicitly supply authored PE fixtures on a Windows fixed local drive"]
    fn read_authored_pe_architecture_and_file_version_without_launching() {
        let root = PathBuf::from(
            std::env::var_os("OBTAINIUM_ACCEPTANCE_FIXTURES")
                .expect("Set OBTAINIUM_ACCEPTANCE_FIXTURES to the generated fixture folder"),
        );
        for (label, machine) in [
            ("x86", Architecture::X86),
            ("x64", Architecture::X64),
            ("arm64", Architecture::Arm64),
        ] {
            for revision in [3, 4] {
                let path = root.join(format!(
                    "obtainium-fixture-{label}-8.1.2.{revision}-setup.exe"
                ));
                assert_eq!(pe_machine(File::open(&path).unwrap()), Some(machine));
                let read = portable_app(&path).unwrap();
                assert_eq!(read.version, format!("8.1.2.{revision}"));
                assert_eq!(
                    read.identity.name,
                    path.file_name().unwrap().to_str().unwrap()
                );
            }
        }
    }

    struct MsiFixture(u32);
    impl Drop for MsiFixture {
        fn drop(&mut self) {
            unsafe { MsiCloseHandle(self.0) };
        }
    }

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn read_authored_summary_only_msi_templates_without_installing() {
        // Create disposable databases containing no product or install tables,
        // embedded files, custom actions, or executable installer sequence.
        let folder = std::env::temp_dir().join(format!(
            "obtainium-msi-summary-fixtures-{}",
            crate::run_id()
        ));
        std::fs::create_dir(&folder).unwrap();
        let folder = Scratch(folder);
        for (id, template, machine) in [
            ("intel", "Intel;1033", Some(Architecture::X86)),
            ("x64", "x64;1033", Some(Architecture::X64)),
            ("arm64", "Arm64;1033", Some(Architecture::Arm64)),
            ("conflicting", "Intel,x64;1033", None),
            ("missing", ";1033", None),
        ] {
            let path = folder.0.join(format!("{id}.msi"));
            let mut db = 0;
            assert_eq!(
                unsafe { MsiOpenDatabaseW(wide(&path).as_ptr(), MSIDBOPEN_CREATE, &mut db) },
                ERROR_SUCCESS
            );
            let db = MsiFixture(db);
            let mut info = 0;
            assert_eq!(
                unsafe { MsiGetSummaryInformationW(db.0, null(), 1, &mut info) },
                ERROR_SUCCESS
            );
            let info = MsiFixture(info);
            const SUMMARY_TEXT: u32 = 30; // VT_LPSTR, set with the wide MSI wrapper.
            assert_eq!(
                unsafe {
                    MsiSummaryInfoSetPropertyW(
                        info.0,
                        PID_TEMPLATE,
                        SUMMARY_TEXT,
                        0,
                        null_mut(),
                        wide(template).as_ptr(),
                    )
                },
                ERROR_SUCCESS
            );
            assert_eq!(unsafe { MsiSummaryInfoPersist(info.0) }, ERROR_SUCCESS);
            drop(info);
            assert_eq!(unsafe { MsiDatabaseCommit(db.0) }, ERROR_SUCCESS);
            drop(db);
            assert_eq!(msi_machine(&path), machine);
        }
    }
}

#[cfg(test)]
mod staging_fixtures {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::Write;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(case: &str) -> Self {
            let p =
                std::env::temp_dir().join(format!("obtainium-staging-{case}-{}", crate::run_id()));
            std::fs::create_dir(&p).unwrap();
            Self(p)
        }

        fn verify_cleanup(&self) {
            assert!(
                self.0
                    .join("InstallerStaging")
                    .read_dir()
                    .unwrap()
                    .next()
                    .is_none()
            );
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn device() -> Device {
        Device {
            host: Some(Architecture::X64),
            ..Default::default()
        }
    }

    fn payload(arch: &str) -> Vec<u8> {
        let root = std::env::var_os("OBTAINIUM_ACCEPTANCE_FIXTURES")
            .expect("Set OBTAINIUM_ACCEPTANCE_FIXTURES to the generated fixture folder");
        let path = PathBuf::from(root).join(format!("obtainium-fixture-{arch}-8.1.2.3-setup.exe"));
        assert!(std::fs::metadata(&path).unwrap().len() <= 65536);
        std::fs::read(path).unwrap()
    }

    fn make_asset(data: &[u8]) -> Asset {
        Asset {
            name: "authored-fixture-x64-setup.exe".into(),
            url: "https://github.com/example/obtainium-fixture/releases/download/v1/authored-fixture-x64-setup.exe".parse().unwrap(),
            size: data.len() as u64,
            sha256: Some(Sha256::digest(data).into()),
        }
    }

    fn push(expected: &Asset, f: &mut File, data: &[u8]) -> Result<(), String> {
        verify_stream(data, f, expected.size, expected.sha256.as_ref().unwrap())
    }

    #[test]
    #[ignore = "reads authored fixture bytes only; never executes any installer"]
    fn staging_accepts_exact_authored_pe_then_discards_without_handoff() {
        let folder = Fixture::new("positive");
        let data = payload("x64");
        let asset = make_asset(&data);
        let staged = stage_with_download(
            &folder.0,
            Forge::GitHub,
            &asset,
            &device(),
            |expected, f| push(expected, f, &data),
        )
        .unwrap();
        assert_eq!(std::fs::read(&staged.area.path).unwrap(), data);
        assert!(
            OpenOptions::new()
                .write(true)
                .open(&staged.area.path)
                .is_err()
        );
        assert!(std::fs::remove_file(&staged.area.path).is_err());
        assert_eq!(
            staged
                .area
                .path
                .parent()
                .unwrap()
                .read_dir()
                .unwrap()
                .count(),
            1
        );
        assert_eq!(staged.source, asset.url.as_str());
        drop(staged);
        folder.verify_cleanup();
    }

    #[test]
    #[ignore = "uses authored bytes and local files; never executes any installer"]
    fn staging_rejects_bad_stream_wrong_machine_and_invalid_final_bytes() {
        let folder = Fixture::new("negative");
        let data = payload("x64");
        let asset = make_asset(&data);
        let mut corrupt = data.clone();
        let last = corrupt.last_mut().unwrap();
        *last ^= 1;
        let mut larger = data.clone();
        larger.push(0);
        for body in [&data[..data.len() - 1], &corrupt, &larger] {
            assert!(
                stage_with_download(
                    &folder.0,
                    Forge::GitHub,
                    &asset,
                    &device(),
                    |expected, f| push(expected, f, body)
                )
                .is_err()
            );
            folder.verify_cleanup();
        }
        let error = stage_with_download(&folder.0, Forge::GitHub, &asset, &device(), |_, f| {
            f.write_all(&corrupt).map_err(|e| e.to_string())
        })
        .err()
        .unwrap();
        assert!(error.starts_with("The staged file did not match"));
        folder.verify_cleanup();
        for bytes in [payload("arm64"), b"not a PE file".to_vec()] {
            let candidate = make_asset(&bytes);
            let error = stage_with_download(
                &folder.0,
                Forge::GitHub,
                &candidate,
                &device(),
                |expected, f| push(expected, f, &bytes),
            )
            .err()
            .unwrap();
            assert!(error.contains("architecture could not be verified"));
            folder.verify_cleanup();
        }
    }

    #[test]
    #[ignore = "uses authored PE bytes and local channels; never invokes Attachment Services"]
    fn sent_but_unclaimed_and_disconnected_worker_results_both_clean_up() {
        let fixture = Fixture::new("worker-drop");
        let data = payload("x64");
        let asset = make_asset(&data);
        for queued in [false, true] {
            let staged = stage_with_download(
                &fixture.0,
                Forge::GitHub,
                &asset,
                &device(),
                |expected, f| push(expected, f, &data),
            )
            .unwrap();
            let path = staged.area.path.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            if queued {
                assert!(tx.send(staged).is_ok());
                assert!(path.is_file());
                drop(rx);
            } else {
                drop(rx);
                assert!(tx.send(staged).is_err());
            }
            assert!(!path.exists());
            fixture.verify_cleanup();
        }
    }

    #[test]
    #[ignore = "uses synthetic return codes only; never invokes Attachment Services"]
    fn synthetic_outcomes_keep_only_submitted_files_and_never_sweep_neighbors() {
        let fixture = Fixture::new("handoff-result");
        let data = payload("x64");
        let asset = make_asset(&data);
        for result in [1, 2, 3, 0] {
            let staged = stage_with_download(
                &fixture.0,
                Forge::GitHub,
                &asset,
                &device(),
                |expected, f| push(expected, f, &data),
            )
            .unwrap();
            let path = staged.area.path.clone();
            let neighbor = staged.area.folder.join("unrelated.txt");
            std::fs::write(&neighbor, b"untouched").unwrap();
            let label = finish_handoff(staged, result);
            assert_eq!(std::fs::read(&neighbor).unwrap(), b"untouched");
            if result == 0 {
                assert_eq!(std::fs::read(&path).unwrap(), data);
                assert!(label.starts_with("Installer handed to Windows"));
            } else {
                assert!(!path.exists());
            }
        }
    }

    #[test]
    #[ignore = "uses an authored local PE and a harmless existing destination marker"]
    fn staging_never_replaces_or_deletes_an_existing_destination() {
        let fixture = Fixture::new("destination-occupied");
        let data = payload("x64");
        let asset = make_asset(&data);
        let mut occupied = None;
        let result = stage_with_download(
            &fixture.0,
            Forge::GitHub,
            &asset,
            &device(),
            |expected, f| {
                let area = fixture
                    .0
                    .join("InstallerStaging")
                    .read_dir()
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                let path = area.join(&expected.name);
                std::fs::write(&path, b"pre-existing marker").unwrap();
                occupied = Some(path);
                push(expected, f, &data)
            },
        );
        assert!(result.is_err());
        let marker = occupied.unwrap();
        assert_eq!(std::fs::read(&marker).unwrap(), b"pre-existing marker");
        assert_eq!(marker.parent().unwrap().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn review_only_scope_and_reserved_names_fail_before_request_or_folder() {
        let folder = Fixture::new("policy");
        let asset = make_asset(b"inert local bytes");
        let no_request = |_: &Asset, _: &mut File| -> Result<(), String> {
            panic!("policy must stop before any writer")
        };
        for forge in [Forge::Blender, Forge::Krita, Forge::GitLab, Forge::Appcast] {
            assert!(stage_with_download(&folder.0, forge, &asset, &device(), no_request).is_err());
        }
        for name in [
            "con.x64-setup.exe",
            "name:x64-setup.exe",
            "traversal/x64-setup.exe",
        ] {
            let selected = Asset {
                name: name.into(),
                ..asset.clone()
            };
            assert!(
                stage_with_download(&folder.0, Forge::GitHub, &selected, &device(), no_request)
                    .is_err()
            );
        }
        assert!(!folder.0.join("InstallerStaging").exists());
    }
}
