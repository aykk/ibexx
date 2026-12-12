//! The sandbox on Windows. Commands run as a second local account,
//! `IbexxSandbox`, made once by `ibexx sandbox setup`. What that account may
//! do is said in permission entries that name it alone: it may edit the
//! workspace, read the tools on PATH, and never open a hidden path or change
//! a protected one. The person's own access is never changed.
//!
//! A low-integrity token was tried first and left: Windows checks the right
//! to delete apart from both the integrity level and a write-restricted
//! token, so a protected file could still be deleted and written anew. A
//! deny entry for an account of its own covers reading, writing and
//! deleting alike.
//!
//! Each command starts on a desktop of its own, so it cannot list the
//! person's windows or send them keys, and it has no right to the clipboard.
//!
//! Entries that cost a walk over every file stay between runs: the edit
//! grant on a workspace (13 s for 84,000 files) and the read grant on a tool
//! folder. The deny entries follow each run's rules. All are written down in
//! `~/.ibexx/sandbox/grants.json`, and `ibexx sandbox remove` takes every one
//! away with the account.

use super::Sandbox;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::ffi::{c_void, OsStr, OsString};
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_CANCELLED, HANDLE, STILL_ACTIVE,
};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    NetLocalGroupAddMembers, NetUserAdd, NetUserDel, NetUserSetInfo, LOCALGROUP_MEMBERS_INFO_0,
    UF_DONT_EXPIRE_PASSWD, UF_PASSWD_CANT_CHANGE, UF_SCRIPT, USER_INFO_1, USER_INFO_1003,
    USER_PRIV_USER,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, GetNamedSecurityInfoW, GetSecurityInfo, SetNamedSecurityInfoW,
    SetSecurityInfo, SE_FILE_OBJECT, SE_WINDOW_OBJECT,
};
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, AddAccessAllowedAceEx, AddAccessDeniedAceEx, AddAce, EqualSid, GetAce,
    GetAclInformation, GetLengthSid, GetSecurityDescriptorControl, GetTokenInformation,
    InitializeAcl, InitializeSecurityDescriptor, LookupAccountNameW, LookupAccountSidW,
    SetFileSecurityW, SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TokenElevation,
    TokenUser, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, CONTAINER_INHERIT_ACE,
    DACL_SECURITY_INFORMATION, INHERITED_ACE, INHERIT_ONLY_ACE, OBJECT_INHERIT_ACE,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED, SID_NAME_USE, TOKEN_ELEVATION, TOKEN_QUERY,
    TOKEN_USER, UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegGetValueW, RegSetValueExW, HKEY,
    HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, RRF_RT_REG_EXPAND_SZ,
    RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CloseWindowStation, CreateDesktopW, OpenWindowStationW, HDESK,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessWithLogonW, GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken,
    ResumeThread, TerminateProcess, WaitForSingleObject, CREATE_NEW_CONSOLE, CREATE_SUSPENDED,
    CREATE_UNICODE_ENVIRONMENT, INFINITE, LOGON_WITH_PROFILE, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOW,
};
use windows_sys::Win32::UI::Shell::{
    DeleteProfileW, ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// The account sandboxed commands run as.
pub const ACCOUNT: &str = "IbexxSandbox";
/// Set on the launcher: what it is to start as the account.
const LAUNCH_VAR: &str = "IBEXX_SANDBOX_LAUNCH";
/// Where Windows keeps an account off the sign-in screen.
const HIDDEN_ACCOUNTS: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList";

// file rights, as the entries below grant and refuse them
const READ: u32 = 0x0012_0089; // FILE_GENERIC_READ
const WRITE: u32 = 0x0012_0116; // FILE_GENERIC_WRITE
const EXECUTE: u32 = 0x0012_00a0; // FILE_GENERIC_EXECUTE
const DELETE: u32 = 0x0001_0000;
const DELETE_CHILD: u32 = 0x40;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const READ_ATTRIBUTES: u32 = 0x80;
const SYNCHRONIZE: u32 = 0x0010_0000;
// writing without the rights every open asks for: a refusal of SYNCHRONIZE
// or READ_CONTROL would stop a protected file from being read as well
const CHANGE: u32 = 0x2 | 0x4 | 0x10 | 0x100 | DELETE | DELETE_CHILD | WRITE_DAC | WRITE_OWNER;
const GENERIC_ALL: u32 = 0x1000_0000;
const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;
const INHERIT: u8 = (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) as u8;

/// One kind of permission entry for the account. The kinds differ in what
/// they grant or refuse, so an entry of ours is known by its rights alone and
/// one kind is taken away without touching another on the same path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    /// The workspace folder itself: everything but deleting or renaming it.
    Root,
    /// Everything beneath the workspace.
    Inside,
    /// A tool folder on PATH, read and run.
    Read,
    /// A parent folder's own attributes, so a path beneath it can be looked
    /// up: Git checks every folder above a repository. Not its contents.
    Attr,
    /// A path outside the workspace that may be written.
    Write,
    /// A hidden path: no reading, writing or deleting.
    DenyAll,
    /// A protected path: read, but never changed, deleted or renamed.
    DenyWrite,
    /// A folder on the way to a hidden or protected path: not renamed, so
    /// the path cannot be moved aside and made again.
    NoDelete,
}

impl Kind {
    /// Allowed or denied, the rights, and whether it is passed down.
    fn entry(self) -> (u8, u32, u8) {
        match self {
            Kind::Root => (ACCESS_ALLOWED, READ | WRITE | EXECUTE, 0),
            Kind::Inside => (
                ACCESS_ALLOWED,
                READ | WRITE | EXECUTE | DELETE,
                INHERIT | INHERIT_ONLY_ACE as u8,
            ),
            Kind::Read => (ACCESS_ALLOWED, READ | EXECUTE, INHERIT),
            Kind::Attr => (ACCESS_ALLOWED, READ_ATTRIBUTES | SYNCHRONIZE, 0),
            Kind::Write => (ACCESS_ALLOWED, READ | WRITE | EXECUTE | DELETE, INHERIT),
            Kind::DenyAll => (
                ACCESS_DENIED,
                READ | WRITE | EXECUTE | DELETE | DELETE_CHILD | WRITE_DAC | WRITE_OWNER,
                INHERIT,
            ),
            Kind::DenyWrite => (ACCESS_DENIED, CHANGE, INHERIT),
            Kind::NoDelete => (ACCESS_DENIED, DELETE, 0),
        }
    }

    /// Entries that cost a walk and harm nothing when left: kept between runs.
    fn lasting(self) -> bool {
        matches!(self, Kind::Root | Kind::Inside | Kind::Read | Kind::Attr)
    }
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

fn last_error(what: &str) -> anyhow::Error {
    anyhow!("{what} failed: {}", std::io::Error::last_os_error())
}

/// Where the sandbox keeps its password and its record of entries. The real
/// home, not IBEXX_HOME: the account belongs to the machine.
fn state_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").filter(|value| !value.is_empty())?;
    Some(PathBuf::from(home).join(".ibexx").join("sandbox"))
}

fn password_file() -> Option<PathBuf> {
    state_dir().map(|dir| dir.join("password"))
}

/// The account's SID, or an error when it is not there.
fn account_sid() -> Result<Vec<u8>> {
    let name = wide(ACCOUNT);
    let (mut sid_len, mut domain_len, mut kind) = (0u32, 0u32, 0 as SID_NAME_USE);
    unsafe {
        LookupAccountNameW(
            null(),
            name.as_ptr(),
            null_mut(),
            &mut sid_len,
            null_mut(),
            &mut domain_len,
            &mut kind,
        )
    };
    if sid_len == 0 {
        bail!("the {ACCOUNT} account is not there: run `ibexx sandbox setup` once");
    }
    let mut sid = vec![0u8; sid_len as usize];
    let mut domain = vec![0u16; domain_len.max(1) as usize];
    let found = unsafe {
        LookupAccountNameW(
            null(),
            name.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        )
    };
    if found == 0 {
        return Err(last_error("looking up the sandbox account"));
    }
    Ok(sid)
}

fn sid_string(sid: &[u8]) -> Result<String> {
    let mut text: *mut u16 = null_mut();
    if unsafe { ConvertSidToStringSidW(sid.as_ptr() as *mut c_void, &mut text) } == 0 {
        return Err(last_error("reading a SID"));
    }
    let out = unsafe { from_wide_ptr(text) };
    unsafe { LocalFree(text.cast()) };
    Ok(out)
}

unsafe fn from_wide_ptr(text: *const u16) -> String {
    let mut len = 0;
    while *text.add(len) != 0 {
        len += 1;
    }
    OsString::from_wide(std::slice::from_raw_parts(text, len))
        .to_string_lossy()
        .into_owned()
}

/// Whether the account and its password are both there.
pub fn available() -> bool {
    password_file().is_some_and(|file| file.is_file()) && account_sid().is_ok()
}

fn protect(data: &[u8]) -> Result<Vec<u8>> {
    crypt(data, true)
}

fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    crypt(data, false)
}

/// Encrypt or decrypt for this Windows user alone.
fn crypt(data: &[u8], seal: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let done = unsafe {
        if seal {
            CryptProtectData(&input, null(), null(), null(), null(), 0, &mut output)
        } else {
            CryptUnprotectData(&input, null_mut(), null(), null(), null(), 0, &mut output)
        }
    };
    if done == 0 {
        return Err(last_error("the Windows data protection call"));
    }
    let out = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    unsafe { LocalFree(output.pbData.cast()) };
    Ok(out)
}

fn password() -> Result<String> {
    let file = password_file().context("no home folder")?;
    let sealed = fs::read(&file).with_context(|| {
        format!(
            "no sandbox password at {}: run `ibexx sandbox setup` once",
            file.display()
        )
    })?;
    String::from_utf8(unprotect(&sealed)?).context("the sandbox password is not text")
}

// ------------------------------------------------------------ permission entries

/// Add or take away one entry of ours on `path`. True if anything changed.
fn edit(path: &Path, sid: &[u8], kind: Kind, add: bool) -> Result<bool> {
    let (kind_type, mask, flags) = kind.entry();
    let name = wide(path);
    let mut dacl: *mut ACL = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    let got = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut sd,
        )
    };
    if got != 0 {
        bail!(
            "reading the permissions of {}: {}",
            path.display(),
            std::io::Error::from_raw_os_error(got as i32)
        );
    }
    let result = unsafe { rewrite(path, &name, sd, dacl, sid, kind_type, mask, flags, add) };
    unsafe { LocalFree(sd) };
    result
}

#[allow(clippy::too_many_arguments)]
unsafe fn rewrite(
    path: &Path,
    name: &[u16],
    sd: PSECURITY_DESCRIPTOR,
    dacl: *mut ACL,
    sid: &[u8],
    kind_type: u8,
    mask: u32,
    flags: u8,
    add: bool,
) -> Result<bool> {
    if dacl.is_null() {
        bail!(
            "{} has no permission list at all, so anyone may open it; Ibexx will not narrow it",
            path.display()
        );
    }
    let mut info: ACL_SIZE_INFORMATION = std::mem::zeroed();
    if GetAclInformation(
        dacl,
        (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
        std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
        AclSizeInformation,
    ) == 0
    {
        return Err(last_error("reading a permission list"));
    }
    let ours = |ace: *const ACE_HEADER| -> bool {
        let header = &*ace;
        if header.AceType != kind_type
            || header.AceFlags & INHERITED_ACE as u8 != 0
            || header.AceFlags & INHERIT_ONLY_ACE as u8 != flags & INHERIT_ONLY_ACE as u8
        {
            return false;
        }
        let ace_mask = *(ace.cast::<u8>().add(4) as *const u32);
        ace_mask == mask
            && EqualSid(
                ace.cast::<u8>().add(8) as *mut c_void,
                sid.as_ptr() as *mut c_void,
            ) != 0
    };
    let mut aces = Vec::new();
    let mut present = false;
    for index in 0..info.AceCount {
        let mut ace: *mut c_void = null_mut();
        if GetAce(dacl, index, &mut ace) == 0 {
            return Err(last_error("reading a permission entry"));
        }
        let ace = ace as *const ACE_HEADER;
        if ours(ace) {
            present = true;
            continue;
        }
        aces.push(ace);
    }
    if present == add {
        return Ok(false);
    }
    let revision = (*dacl).AclRevision as u32;
    let size = info.AclBytesInUse + 16 + GetLengthSid(sid.as_ptr() as *mut c_void);
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    let acl = buffer.as_mut_ptr() as *mut ACL;
    if InitializeAcl(acl, size, revision) == 0 {
        return Err(last_error("making a permission list"));
    }
    let explicit = |ace: *const ACE_HEADER| (*ace).AceFlags & INHERITED_ACE as u8 == 0;
    let denied = |ace: *const ACE_HEADER| (*ace).AceType == ACCESS_DENIED;
    let copy = |ace: *const ACE_HEADER| -> Result<()> {
        if AddAce(
            acl,
            revision,
            u32::MAX,
            ace as *const c_void,
            (*ace).AceSize as u32,
        ) == 0
        {
            return Err(last_error("copying a permission entry"));
        }
        Ok(())
    };
    let ours_new = |deny: bool| -> Result<()> {
        let sid = sid.as_ptr() as *mut c_void;
        let done = if deny {
            AddAccessDeniedAceEx(acl, revision, flags as u32, mask, sid)
        } else {
            AddAccessAllowedAceEx(acl, revision, flags as u32, mask, sid)
        };
        if done == 0 {
            return Err(last_error("adding a permission entry"));
        }
        Ok(())
    };
    // the order Windows expects: explicit refusals, explicit grants, then what is inherited
    for &ace in aces.iter().filter(|&&ace| explicit(ace) && denied(ace)) {
        copy(ace)?;
    }
    if add && kind_type == ACCESS_DENIED {
        ours_new(true)?;
    }
    for &ace in aces.iter().filter(|&&ace| explicit(ace) && !denied(ace)) {
        copy(ace)?;
    }
    if add && kind_type == ACCESS_ALLOWED {
        ours_new(false)?;
    }
    for &ace in aces.iter().filter(|&&ace| !explicit(ace)) {
        copy(ace)?;
    }
    let mut control = 0u16;
    let mut sd_revision = 0u32;
    GetSecurityDescriptorControl(sd, &mut control, &mut sd_revision);
    let protected = control & SE_DACL_PROTECTED != 0;
    if flags & INHERIT != 0 && path.is_dir() {
        // an entry passed down reaches every file beneath: Windows walks them
        let info = DACL_SECURITY_INFORMATION
            | if protected {
                PROTECTED_DACL_SECURITY_INFORMATION
            } else {
                UNPROTECTED_DACL_SECURITY_INFORMATION
            };
        let set = SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            info,
            null_mut(),
            null_mut(),
            acl,
            null_mut(),
        );
        if set != 0 {
            bail!(
                "changing the permissions of {}: {}",
                path.display(),
                std::io::Error::from_raw_os_error(set as i32)
            );
        }
    } else {
        // this one object only: nothing beneath it is walked
        let mut descriptor = [0u64; 8];
        let new_sd = descriptor.as_mut_ptr() as PSECURITY_DESCRIPTOR;
        if InitializeSecurityDescriptor(new_sd, 1) == 0
            || SetSecurityDescriptorDacl(new_sd, 1, acl, 0) == 0
            || SetSecurityDescriptorControl(
                new_sd,
                SE_DACL_AUTO_INHERITED | SE_DACL_PROTECTED,
                control & (SE_DACL_AUTO_INHERITED | SE_DACL_PROTECTED),
            ) == 0
        {
            return Err(last_error("making a security descriptor"));
        }
        if SetFileSecurityW(name.as_ptr(), DACL_SECURITY_INFORMATION, new_sd) == 0 {
            return Err(last_error(&format!(
                "changing the permissions of {}",
                path.display()
            )));
        }
    }
    Ok(true)
}

/// Every entry of ours, as written down, and which running processes need it.
#[derive(Default, Serialize, Deserialize)]
struct Grants {
    #[serde(default)]
    entries: Vec<Grant>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Grant {
    path: PathBuf,
    kind: Kind,
    /// The processes whose rules call for it. A deny entry nobody needs is
    /// taken away when it would get in a run's way.
    #[serde(default)]
    pids: Vec<u32>,
}

fn grants_file() -> Result<PathBuf> {
    Ok(state_dir().context("no home folder")?.join("grants.json"))
}

fn load() -> Result<Grants> {
    match fs::read(grants_file()?) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Grants::default()),
        Err(error) => Err(error.into()),
    }
}

fn save(grants: &Grants) -> Result<()> {
    let file = grants_file()?;
    fs::create_dir_all(file.parent().unwrap())?;
    let tmp = file.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(grants)?)?;
    fs::rename(tmp, file)?;
    Ok(())
}

/// Held while the record and the entries change: one Ibexx process at a time.
struct Lock(#[allow(dead_code)] fs::File);

fn lock() -> Result<Lock> {
    let dir = state_dir().context("no home folder")?;
    fs::create_dir_all(&dir)?;
    let path = dir.join("lock");
    let started = Instant::now();
    loop {
        // opened without sharing: a second opener waits
        match fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(&path)
        {
            Ok(file) => return Ok(Lock(file)),
            Err(_) if started.elapsed() < Duration::from_secs(120) => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(error) => {
                return Err(error).context("waiting for another Ibexx to finish with the sandbox")
            }
        }
    }
}

fn alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code == STILL_ACTIVE as u32
    }
}

/// The folders above `path`, nearest first.
fn ancestors(path: &Path) -> impl Iterator<Item = &Path> {
    path.ancestors().skip(1)
}

/// Tool folders on PATH that lie in the person's own profile, which the
/// account cannot read until it is let in. Elsewhere, as under Program
/// Files, every account may already read.
fn tool_folders() -> &'static [PathBuf] {
    static FOLDERS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    FOLDERS.get_or_init(|| {
        let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
            return Vec::new();
        };
        let mut out: Vec<PathBuf> = Vec::new();
        let mut add = |folder: PathBuf| {
            if folder.is_dir() && !out.contains(&folder) {
                out.push(folder);
            }
        };
        for folder in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
            let lower = folder.to_string_lossy().to_lowercase();
            // app aliases there are links the account cannot follow anyway
            if !folder.starts_with(&profile) || lower.contains(r"\microsoft\windowsapps") {
                continue;
            }
            // a tool on PATH that reads what is kept beside it: rustup's
            // toolchains and cargo's downloaded crates, python's per-user packages
            if lower.ends_with(r"\.cargo\bin") {
                add(profile.join(".rustup"));
                add(profile.join(".cargo"));
            }
            if lower.contains(r"\programs\python\") {
                add(profile.join("AppData").join("Roaming").join("Python"));
            }
            add(folder);
        }
        out
    })
}

// a path in its everyday form, `C:\x` for `\\?\C:\x`, so a path given one way
// is found inside a folder given the other
use crate::tools::plain_path as plain;

/// The entries `sandbox` needs for `workspace`.
fn wanted(sandbox: &Sandbox, workspace: &Path) -> Vec<(PathBuf, Kind)> {
    let workspace = &plain(workspace);
    let plain_all = |paths: &[PathBuf]| paths.iter().map(|path| plain(path)).collect::<Vec<_>>();
    let (hidden, masked, protected, writable) = (
        plain_all(&sandbox.hidden),
        plain_all(&sandbox.masked),
        plain_all(&sandbox.protected),
        plain_all(&sandbox.writable),
    );
    let mut out = vec![
        (workspace.to_path_buf(), Kind::Root),
        (workspace.to_path_buf(), Kind::Inside),
    ];
    let reach = |path: &Path, out: &mut Vec<(PathBuf, Kind)>| {
        for folder in ancestors(path) {
            out.push((folder.to_path_buf(), Kind::Attr));
        }
    };
    reach(workspace, &mut out);
    for folder in tool_folders() {
        out.push((folder.clone(), Kind::Read));
        reach(folder, &mut out);
    }
    for path in &writable {
        out.push((path.clone(), Kind::Write));
        reach(path, &mut out);
    }
    // a guarded path inside the workspace: the folders on the way to it are not renamed
    let keep_in_place = |path: &Path, out: &mut Vec<(PathBuf, Kind)>| {
        if path.starts_with(workspace) {
            for folder in ancestors(path).take_while(|folder| *folder != workspace) {
                out.push((folder.to_path_buf(), Kind::NoDelete));
            }
        }
    };
    for path in hidden.iter().chain(&masked) {
        if path.exists() {
            out.push((path.clone(), Kind::DenyAll));
            keep_in_place(path, &mut out);
        }
    }
    for path in &protected {
        if path.exists() {
            out.push((path.clone(), Kind::DenyWrite));
            keep_in_place(path, &mut out);
        }
    }
    let mut seen = HashSet::new();
    out.retain(|entry| seen.insert(entry.clone()));
    out
}

/// What this process has already put in place.
fn applied() -> &'static Mutex<HashSet<(PathBuf, Kind)>> {
    static APPLIED: OnceLock<Mutex<HashSet<(PathBuf, Kind)>>> = OnceLock::new();
    APPLIED.get_or_init(Default::default)
}

/// Put in place every entry the run needs, and take away deny entries in
/// this workspace that no running Ibexx needs. A deny left behind only ever
/// refuses the account more, never the person.
fn ensure(sandbox: &Sandbox, workspace: &Path) -> Result<()> {
    let wanted = wanted(sandbox, workspace);
    let workspace = &plain(workspace);
    // what this command is to read: a path an earlier command of this run
    // was kept from is opened to the account again for it. the next command
    // that is kept from it finds the entry gone and puts it back
    let open: Vec<PathBuf> = sandbox.open.iter().map(|path| plain(path)).collect();
    let shut = |path: &Path, kind: Kind| kind == Kind::DenyAll && open.iter().any(|o| o == path);
    let mut done = applied().lock().unwrap_or_else(|e| e.into_inner());
    if wanted.iter().all(|entry| done.contains(entry))
        && !done.iter().any(|(path, kind)| shut(path, *kind))
    {
        return Ok(());
    }
    let sid = account_sid()?;
    let _lock = lock()?;
    let mut grants = load()?;
    let me = std::process::id();
    grants.entries.retain(|grant| grant.path.exists());
    for grant in &mut grants.entries {
        grant.pids.retain(|&pid| alive(pid));
    }
    // deny entries in this workspace that this run does not want and nobody
    // needs, and the ones on a path this command is to read. another Ibexx
    // that is running and kept from that path keeps it shut
    let stale: Vec<Grant> = grants
        .entries
        .iter()
        .filter(|grant| {
            let unwanted = !grant.kind.lasting()
                && grant.pids.is_empty()
                && (grant.kind == Kind::Write || grant.path.starts_with(workspace))
                && !wanted.contains(&(grant.path.clone(), grant.kind));
            let opened = shut(&grant.path, grant.kind) && grant.pids.iter().all(|&pid| pid == me);
            unwanted || opened
        })
        .cloned()
        .collect();
    for grant in &stale {
        edit(&grant.path, &sid, grant.kind, false)?;
        done.remove(&(grant.path.clone(), grant.kind));
    }
    grants.entries.retain(|grant| {
        !stale
            .iter()
            .any(|old| old.path == grant.path && old.kind == grant.kind)
    });
    let mut result = Ok(());
    for (path, kind) in &wanted {
        let have = grants
            .entries
            .iter()
            .position(|grant| &grant.path == path && grant.kind == *kind);
        let index = match have {
            Some(index) => index,
            None => {
                let slow = kind.entry().2 & INHERIT != 0 && path.is_dir() && kind.lasting();
                if slow {
                    eprintln!(
                        "ibexx: letting the sandbox account into {} (once; it takes a while for a big folder)",
                        path.display()
                    );
                }
                match edit(path, &sid, *kind, true) {
                    Ok(_) => {}
                    // a parent folder that is not the person's to change: the
                    // look-up through it works without the entry, or not at all
                    Err(_) if *kind == Kind::Attr => continue,
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
                grants.entries.push(Grant {
                    path: path.clone(),
                    kind: *kind,
                    pids: Vec::new(),
                });
                grants.entries.len() - 1
            }
        };
        let grant = &mut grants.entries[index];
        if !kind.lasting() && !grant.pids.contains(&me) {
            grant.pids.push(me);
        }
        done.insert((path.clone(), *kind));
    }
    save(&grants)?;
    result
}

// ------------------------------------------------------------ starting commands

#[derive(Serialize, Deserialize)]
struct Launch {
    shell: PathBuf,
    command: String,
    /// Set when the sandbox could not be made ready: the launcher says so and
    /// runs nothing.
    #[serde(default)]
    error: Option<String>,
}

/// The program that starts a command as the account: Ibexx itself.
fn launcher() -> PathBuf {
    if let Some(given) = std::env::var_os("IBEXX_SANDBOX_LAUNCHER") {
        return PathBuf::from(given);
    }
    let me = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ibexx.exe"));
    // the command line, or the desktop app, which runs its tries' commands the same way
    let is_ibexx = |path: &Path| {
        path.file_stem().is_some_and(|stem| {
            stem.eq_ignore_ascii_case("ibexx") || stem.eq_ignore_ascii_case("ibexx-app")
        })
    };
    if is_ibexx(&me) {
        return me;
    }
    // a test or another program built on the library: the ibexx beside it
    for folder in me.ancestors().skip(1).take(2) {
        let candidate = folder.join("ibexx.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("ibexx.exe")
}

/// The command that runs `command` as the account, in `workspace`.
pub fn wrap(sandbox: &Sandbox, workspace: &Path, command: &str) -> Command {
    let error = ensure(sandbox, workspace)
        .err()
        .map(|error| format!("{error:#}"));
    let launch = Launch {
        shell: crate::tools::shell().to_path_buf(),
        command: command.to_string(),
        error,
    };
    let mut c = Command::new(launcher());
    c.env(
        LAUNCH_VAR,
        serde_json::to_string(&launch).unwrap_or_default(),
    )
    .current_dir(workspace);
    c
}

/// In the launcher: start the command as the account, wait for it, and give
/// back its exit code. None when this process is not a launcher.
pub fn launched() -> Option<i32> {
    let spec = std::env::var(LAUNCH_VAR).ok()?;
    std::env::remove_var(LAUNCH_VAR);
    Some(match launch(&spec) {
        Ok(code) => code as i32,
        Err(error) => {
            eprintln!("ibexx: the sandbox did not run the command: {error:#}");
            126
        }
    })
}

fn launch(spec: &str) -> Result<u32> {
    let launch: Launch = serde_json::from_str(spec).context("reading what to run")?;
    if let Some(error) = launch.error {
        bail!(error);
    }
    let line = format!(
        "{} -c {}",
        quote(&launch.shell.to_string_lossy()),
        quote(&launch.command)
    );
    run_as_account(&launch.shell, &line, &std::env::current_dir()?, true)
}

/// One argument as Windows programs split their command line.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        return arg.to_string();
    }
    // as std::process::Command writes it: backslashes before a quote, and
    // at the end, are doubled; the quote itself is escaped
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
        } else {
            if c == '"' {
                out.extend(std::iter::repeat_n('\\', slashes + 1));
            }
            slashes = 0;
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

/// The account's own folders, as Windows set them up at its first sign-in.
fn account_profile(sid: &[u8]) -> Option<PathBuf> {
    let key = wide(format!(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{}",
        sid_string(sid).ok()?
    ));
    let value = wide("ProfileImagePath");
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    let got = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if got != 0 {
        return None;
    }
    let text = unsafe { from_wide_ptr(buffer.as_ptr()) };
    // %SystemDrive% is the only variable Windows writes there
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    Some(PathBuf::from(text.replace("%SystemDrive%", &drive)))
}

/// The environment the command gets: this one, with the account's own
/// folders for home and temporary files, and Git told that a repository
/// owned by the person is safe to work in.
fn environment(profile: Option<&Path>) -> Vec<u16> {
    let mut vars: BTreeMap<String, (OsString, OsString)> = BTreeMap::new();
    for (key, value) in std::env::vars_os() {
        vars.insert(key.to_string_lossy().to_uppercase(), (key, value));
    }
    let mut set = |key: &str, value: OsString| {
        vars.insert(key.to_uppercase(), (key.into(), value));
    };
    if let Some(profile) = profile {
        let local = profile.join("AppData").join("Local");
        set("USERPROFILE", profile.into());
        set("HOME", profile.into());
        set("APPDATA", profile.join("AppData").join("Roaming").into());
        set("LOCALAPPDATA", local.clone().into());
        set("TEMP", local.join("Temp").into());
        set("TMP", local.join("Temp").into());
        let text = profile.to_string_lossy();
        if let Some((drive, rest)) = text.split_once(':') {
            set("HOMEDRIVE", format!("{drive}:").into());
            set("HOMEPATH", rest.to_string().into());
        }
    }
    set("USERNAME", ACCOUNT.into());
    let count: usize = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    set(&format!("GIT_CONFIG_KEY_{count}"), "safe.directory".into());
    set(&format!("GIT_CONFIG_VALUE_{count}"), "*".into());
    set("GIT_CONFIG_COUNT", (count + 1).to_string().into());
    let mut block = Vec::new();
    for (key, value) in vars.values() {
        block.extend(key.encode_wide());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

/// A desktop of the command's own. On the person's desktop a sandboxed
/// program could list their windows and send them keys; Windows keeps
/// windows and input apart by desktop. Closed when dropped, after the
/// command. (A window station of its own would keep the clipboard apart
/// too, but a process started as another account on one never got going.)
struct PrivateDesktop {
    desktop: HDESK,
    /// `WinSta0\name`, as a process is told where to start.
    name: Vec<u16>,
}

impl PrivateDesktop {
    fn new(account: &[u8]) -> Result<PrivateDesktop> {
        let me = current_user_sid()?;
        // the account, the person, and the system: nobody else may open it
        let sddl = wide(format!(
            "D:(A;;GA;;;{})(A;;GA;;;{})(A;;GA;;;SY)",
            sid_string(account)?,
            me
        ));
        let name = format!("IbexxSandbox{}", std::process::id());
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sd,
                null_mut(),
            ) == 0
            {
                return Err(last_error("describing who may use the sandbox desktop"));
            }
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let desktop = CreateDesktopW(
                wide(&name).as_ptr(),
                null(),
                null(),
                0,
                GENERIC_ALL,
                &attributes,
            );
            let error = desktop
                .is_null()
                .then(|| last_error("making a desktop for the sandbox"));
            LocalFree(sd);
            if let Some(error) = error {
                return Err(error);
            }
            Ok(PrivateDesktop {
                desktop,
                name: wide(format!(r"WinSta0\{name}")),
            })
        }
    }
}

impl Drop for PrivateDesktop {
    fn drop(&mut self) {
        unsafe {
            CloseDesktop(self.desktop);
        }
    }
}

/// Let the account use the person's window station: a program starting on
/// any desktop in it needs that. Only what starting takes: no clipboard, no
/// reading the screen, no changing who may use it. Windows makes the window
/// station anew at each sign-in, so the entry goes with it.
fn let_into_station(account: &[u8]) -> Result<()> {
    // enumerate desktops, read attributes, global atoms, exit windows,
    // enumerate, read control. measured: without exit windows no program
    // starts; the clipboard (0x4) and the screen (0x200) are not needed
    const MASK: u32 = 0x0002_0163;
    unsafe {
        let station = OpenWindowStationW(wide("WinSta0").as_ptr(), 0, 0x0002_0000 | WRITE_DAC);
        if station.is_null() {
            return Err(last_error("opening the window station"));
        }
        let result = (|| {
            let mut dacl: *mut ACL = null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let got = GetSecurityInfo(
                station,
                SE_WINDOW_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            );
            if got != 0 || dacl.is_null() {
                bail!("reading the window station's permissions (error {got})");
            }
            let mut info: ACL_SIZE_INFORMATION = std::mem::zeroed();
            GetAclInformation(
                dacl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            );
            let mut aces = Vec::new();
            for index in 0..info.AceCount {
                let mut ace: *mut c_void = null_mut();
                GetAce(dacl, index, &mut ace);
                let header = &*(ace as *const ACE_HEADER);
                let mask = *(ace.cast::<u8>().add(4) as *const u32);
                if header.AceType == ACCESS_ALLOWED
                    && mask == MASK
                    && EqualSid(
                        ace.cast::<u8>().add(8) as *mut c_void,
                        account.as_ptr() as *mut c_void,
                    ) != 0
                {
                    LocalFree(sd);
                    return Ok(());
                }
                aces.push(ace as *const ACE_HEADER);
            }
            let size = info.AclBytesInUse + 16 + GetLengthSid(account.as_ptr() as *mut c_void);
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            let acl = buffer.as_mut_ptr() as *mut ACL;
            let revision = (*dacl).AclRevision as u32;
            InitializeAcl(acl, size, revision);
            for ace in aces {
                AddAce(
                    acl,
                    revision,
                    u32::MAX,
                    ace as *const c_void,
                    (*ace).AceSize as u32,
                );
            }
            AddAccessAllowedAceEx(acl, revision, 0, MASK, account.as_ptr() as *mut c_void);
            let set = SetSecurityInfo(
                station,
                SE_WINDOW_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null_mut(),
            );
            LocalFree(sd);
            if set != 0 {
                bail!("letting the sandbox account use the window station (error {set})");
            }
            Ok(())
        })();
        CloseWindowStation(station);
        result
    }
}

/// This process's user, as a SID string.
fn current_user_sid() -> Result<String> {
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(last_error("reading this process's user"));
        }
        let mut size = 0u32;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size);
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        );
        CloseHandle(token);
        if ok == 0 {
            return Err(last_error("reading this process's user"));
        }
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let sid = user.User.Sid as *const u8;
        let len = GetLengthSid(user.User.Sid) as usize;
        sid_string(std::slice::from_raw_parts(sid, len))
    }
}

/// Start `app` with `line` as the account and wait for it. Its standard
/// streams are this process's own; it is killed with this process.
fn run_as_account(app: &Path, line: &str, dir: &Path, wait: bool) -> Result<u32> {
    let sid = account_sid()?;
    let password = password()?;
    let mut env = environment(account_profile(&sid).as_deref());
    let_into_station(&sid)?;
    let mut desktop = PrivateDesktop::new(&sid)?;
    // a program that cannot start exits with an error, and puts no box on the person's screen
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX)
    };
    let user = wide(ACCOUNT);
    let domain = wide(".");
    let secret = wide(&password);
    let app_w = wide(app);
    let mut line_w = wide(line);
    let dir_w = wide(dir);
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err(last_error("making a job object"));
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        startup.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
        startup.wShowWindow = SW_HIDE as u16;
        startup.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
        startup.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
        startup.hStdError = GetStdHandle(STD_ERROR_HANDLE);
        startup.lpDesktop = desktop.name.as_mut_ptr();
        let mut process: PROCESS_INFORMATION = std::mem::zeroed();
        let started = CreateProcessWithLogonW(
            user.as_ptr(),
            domain.as_ptr(),
            secret.as_ptr(),
            LOGON_WITH_PROFILE,
            app_w.as_ptr(),
            line_w.as_mut_ptr(),
            CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED | CREATE_NEW_CONSOLE,
            env.as_mut_ptr().cast(),
            dir_w.as_ptr(),
            &startup,
            &mut process,
        );
        if started == 0 {
            let error = last_error(&format!("starting {} as {ACCOUNT}", app.display()));
            CloseHandle(job);
            return Err(error);
        }
        // in the job, or not at all: a command Ibexx stops must not live on
        if AssignProcessToJobObject(job, process.hProcess) == 0 {
            let error = last_error("holding the command in a job");
            TerminateProcess(process.hProcess, 1);
            close(&[process.hProcess, process.hThread, job]);
            return Err(error);
        }
        ResumeThread(process.hThread);
        let mut code = 0u32;
        if wait {
            WaitForSingleObject(process.hProcess, INFINITE);
            GetExitCodeProcess(process.hProcess, &mut code);
        }
        close(&[process.hProcess, process.hThread, job]);
        Ok(code)
    }
}

unsafe fn close(handles: &[HANDLE]) {
    for &handle in handles {
        if !handle.is_null() {
            CloseHandle(handle);
        }
    }
}

// ------------------------------------------------------------ setup and removal

fn elevated() -> bool {
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut size = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        ) != 0;
        CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Run this program again with `args`, as an administrator, and wait for it.
fn as_admin(args: &str) -> Result<()> {
    let exe = wide(std::env::current_exe()?);
    let verb = wide("runas");
    let params = wide(args);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = exe.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            if GetLastError() == ERROR_CANCELLED {
                bail!("the admin prompt was declined, so nothing was changed");
            }
            return Err(last_error("asking for admin rights"));
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        if code != 0 {
            bail!("the part that needs admin rights failed (exit code {code})");
        }
    }
    Ok(())
}

/// `ibexx sandbox setup`: make the account, once. Asks for admin rights.
pub fn setup() -> Result<()> {
    if elevated() {
        admin_setup()?;
    } else {
        println!("Windows will ask for admin rights once, to make the {ACCOUNT} account.");
        as_admin("sandbox setup --admin")?;
    }
    if !available() {
        bail!("the {ACCOUNT} account was not made");
    }
    // the first sign-in makes the account's own folders; done now, not in the first command
    let cmd = PathBuf::from(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
    // started where every account may look: Windows refuses a folder the account cannot open
    let windows =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()));
    let code = run_as_account(&cmd, "cmd.exe /c exit 0", &windows, true)?;
    if code != 0 {
        bail!("a first command as {ACCOUNT} failed (exit code {code})");
    }
    println!(
        "Set up. Sandboxed commands now run as {ACCOUNT}, a local account kept off the sign-in screen. `ibexx sandbox remove` takes it away."
    );
    Ok(())
}

/// The admin part of setup: the account, its group, hiding it, and its
/// password kept for this Windows user alone.
pub fn admin_setup() -> Result<()> {
    let mut bytes = [0u8; 18];
    getrandom::getrandom(&mut bytes).map_err(|e| anyhow!("no random bytes: {e}"))?;
    // long and random, with every kind of character a password rule asks for
    let password: String = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>() + "aA1!";
    let name = wide(ACCOUNT);
    let secret = wide(&password);
    let comment = wide("Runs Ibexx's sandboxed commands");
    unsafe {
        let info = USER_INFO_1 {
            usri1_name: name.as_ptr() as *mut u16,
            usri1_password: secret.as_ptr() as *mut u16,
            usri1_password_age: 0,
            usri1_priv: USER_PRIV_USER,
            usri1_home_dir: null_mut(),
            usri1_comment: comment.as_ptr() as *mut u16,
            usri1_flags: UF_SCRIPT | UF_DONT_EXPIRE_PASSWD | UF_PASSWD_CANT_CHANGE,
            usri1_script_path: null_mut(),
        };
        let mut bad = 0u32;
        let added = NetUserAdd(null(), 1, (&info as *const USER_INFO_1).cast(), &mut bad);
        // 2224: it is there already; it gets a new password, kept as below
        if added == 2224 {
            let change = USER_INFO_1003 {
                usri1003_password: secret.as_ptr() as *mut u16,
            };
            let set = NetUserSetInfo(
                null(),
                name.as_ptr(),
                1003,
                (&change as *const USER_INFO_1003).cast(),
                &mut bad,
            );
            if set != 0 {
                bail!("setting the {ACCOUNT} password failed (error {set})");
            }
        } else if added != 0 {
            bail!("making the {ACCOUNT} account failed (error {added})");
        }
    }
    let sid = account_sid()?;
    // the Users group holds the right to sign in; its name differs by language
    unsafe {
        let mut users: *mut c_void = null_mut();
        let users_text = wide("S-1-5-32-545");
        if ConvertStringSidToSidW(users_text.as_ptr(), &mut users) == 0 {
            return Err(last_error("finding the Users group"));
        }
        let mut group = vec![0u16; 256];
        let mut domain = vec![0u16; 256];
        let (mut group_len, mut domain_len, mut kind) = (256u32, 256u32, 0 as SID_NAME_USE);
        let named = LookupAccountSidW(
            null(),
            users,
            group.as_mut_ptr(),
            &mut group_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        );
        LocalFree(users);
        if named == 0 {
            return Err(last_error("naming the Users group"));
        }
        let member = LOCALGROUP_MEMBERS_INFO_0 {
            lgrmi0_sid: sid.as_ptr() as *mut c_void,
        };
        let joined = NetLocalGroupAddMembers(
            null(),
            group.as_ptr(),
            0,
            (&member as *const LOCALGROUP_MEMBERS_INFO_0).cast(),
            1,
        );
        // 1378: a member already
        if joined != 0 && joined != 1378 {
            bail!("adding {ACCOUNT} to the Users group failed (error {joined})");
        }
        let key_path = wide(HIDDEN_ACCOUNTS);
        let mut key: HKEY = null_mut();
        let opened = RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            key_path.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut key,
            null_mut(),
        );
        if opened != 0 {
            bail!("keeping {ACCOUNT} off the sign-in screen failed (error {opened})");
        }
        let zero = 0u32.to_le_bytes();
        let written = RegSetValueExW(key, name.as_ptr(), 0, REG_DWORD, zero.as_ptr(), 4);
        RegCloseKey(key);
        if written != 0 {
            bail!("keeping {ACCOUNT} off the sign-in screen failed (error {written})");
        }
    }
    let file = password_file().context("no home folder")?;
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(&file, protect(password.as_bytes())?)
        .with_context(|| format!("writing {}", file.display()))?;
    Ok(())
}

/// `ibexx sandbox remove`: take away every entry of ours, then the account.
pub fn remove() -> Result<()> {
    if let Ok(sid) = account_sid() {
        let _lock = lock()?;
        let grants = load()?;
        let mut failed = 0;
        for grant in &grants.entries {
            if grant.path.exists() && edit(&grant.path, &sid, grant.kind, false).is_err() {
                failed += 1;
            }
        }
        if failed > 0 {
            eprintln!("ibexx: {failed} permission entries could not be taken away; they name only {ACCOUNT}, which is going");
        }
        save(&Grants::default())?;
    }
    if elevated() {
        admin_remove()?;
    } else {
        println!("Windows will ask for admin rights once, to remove the {ACCOUNT} account.");
        as_admin("sandbox remove --admin")?;
    }
    if let Some(dir) = state_dir() {
        let _ = fs::remove_dir_all(dir);
    }
    println!("Removed the {ACCOUNT} account and everything Ibexx gave it.");
    Ok(())
}

/// The admin part of removal: the account, its folders, and its line in the
/// list of accounts kept off the sign-in screen.
pub fn admin_remove() -> Result<()> {
    let sid = account_sid().ok().and_then(|sid| sid_string(&sid).ok());
    let name = wide(ACCOUNT);
    unsafe {
        let removed = NetUserDel(null(), name.as_ptr());
        // 2221: not there
        if removed != 0 && removed != 2221 {
            bail!("removing the {ACCOUNT} account failed (error {removed})");
        }
        if let Some(sid) = sid {
            let sid = wide(sid);
            DeleteProfileW(sid.as_ptr(), null(), null());
        }
        let key_path = wide(HIDDEN_ACCOUNTS);
        RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, key_path.as_ptr(), name.as_ptr());
    }
    Ok(())
}
