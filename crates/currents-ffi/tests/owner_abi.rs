//! CUR-034: the owner host opens and closes a dataset through the C ABI.
//! Each test runs under a temporary `Library/Application Support` directory.
//! All data is synthetic.
use currents_ffi::{Status, currents_close_v1, currents_owner_open_v1};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

/// Scratch directories carry only the process ID, so tests that launch a
/// service take turns.
static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

const KEY: [u8; 32] = [0x10; 32];
const OTHER_KEY: [u8; 32] = [0x20; 32];
/// A value no open writes, to show that a failed open wrote nothing.
const UNWRITTEN: u64 = 0xDEAD_BEEF;

/// A temporary home whose `Library/Application Support` is the private root.
struct Home {
    _dir: tempfile::TempDir,
    support: PathBuf,
}
impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let support = dir.path().join("Library/Application Support");
        std::fs::create_dir_all(&support).unwrap();
        Self { _dir: dir, support }
    }
    /// The JSON open request for this home's dataset in `mode`.
    fn request(&self, mode: &str) -> Vec<u8> {
        request(&self.support, mode)
    }
    /// Opens this home's dataset in `mode` with `key`, and returns the status
    /// and the handle it wrote.
    fn open(&self, mode: &str, key: &[u8]) -> (Status, u64) {
        let request = self.request(mode);
        let mut service = UNWRITTEN;
        let status = open(
            Some(&request),
            request.len(),
            Some(key),
            key.len(),
            Some(&mut service),
        );
        (status, service)
    }
}

fn request(support: &Path, mode: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "application_support": support.to_str().unwrap(),
        "dataset_id": "00000000-0000-0000-0000-000003400002",
        "key_id": "10".repeat(16),
        "mode": mode,
    }))
    .unwrap()
}

/// Calls `currents_owner_open_v1` with each slice's pointer, or null for
/// `None`, and the lengths given apart from the slices.
#[expect(
    unsafe_code,
    reason = "the test calls the exported C function with live slices or null"
)]
fn open(
    request: Option<&[u8]>,
    request_len: usize,
    key: Option<&[u8]>,
    key_len: usize,
    out_service: Option<&mut u64>,
) -> Status {
    assert!(request.is_none_or(|r| r.len() >= request_len));
    assert!(key.is_none_or(|k| k.len() >= key_len));
    // SAFETY: each pointer is null or points to at least its length in
    // live bytes, and the output is null or a live `u64`.
    unsafe {
        currents_owner_open_v1(
            request.map_or(std::ptr::null(), <[u8]>::as_ptr),
            request_len,
            key.map_or(std::ptr::null(), <[u8]>::as_ptr),
            key_len,
            out_service.map_or(std::ptr::null_mut(), std::ptr::from_mut),
        )
    }
}

/// Every path under `dir`.
fn paths(dir: &Path) -> Vec<PathBuf> {
    let mut found = vec![];
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(paths(&path));
        }
        found.push(path);
    }
    found
}

#[test]
fn cur_034_abi_open_close() {
    let _serial = serial();
    let home = Home::new();
    let (status, first) = home.open("Create", &KEY);
    assert_eq!(status, Status::Ok);
    assert_ne!(first, 0);
    assert_eq!(currents_close_v1(first), Status::Ok);

    let (status, second) = home.open("Open", &KEY);
    assert_eq!(status, Status::Ok);
    assert_ne!(second, 0);
    assert_ne!(second, first);
    assert_eq!(currents_close_v1(second), Status::Ok);
}

#[test]
fn cur_034_abi_open_refused() {
    let _serial = serial();
    let home = Home::new();
    let (status, created) = home.open("Create", &KEY);
    assert_eq!(status, Status::Ok);
    assert_eq!(currents_close_v1(created), Status::Ok);

    assert_eq!(home.open("Open", &OTHER_KEY), (Status::Refused, UNWRITTEN));

    // The refused open released the dataset, and the right key opens it.
    let (status, opened) = home.open("Open", &KEY);
    assert_eq!(status, Status::Ok);
    assert_eq!(currents_close_v1(opened), Status::Ok);
}

#[test]
fn cur_034_abi_argument_checks() {
    let _serial = serial();
    let home = Home::new();
    let request = home.request("Create");
    let long = [b' '; 65_537];
    let long_key = [0x10; 33];
    let mut named = serde_json::from_slice::<serde_json::Value>(&request).unwrap();
    named["key"] = serde_json::json!("10".repeat(32));
    let named = serde_json::to_vec(&named).unwrap();

    let len = request.len();
    let mut service = UNWRITTEN;
    for case in [
        Case::new("null request", None, len, Some(&KEY), 32),
        Case::new("null key", Some(&request), len, None, 32),
        Case::new("null output", Some(&request), len, Some(&KEY), 32).without_output(),
        Case::new("empty key", Some(&request), len, Some(&KEY), 0),
        Case::new("short key", Some(&request), len, Some(&KEY), 31),
        Case::new("long key", Some(&request), len, Some(&long_key), 33),
        Case::new("empty request", Some(&request), 0, Some(&KEY), 32),
        Case::new("long request", Some(&long), 65_537, Some(&KEY), 32),
        Case::new("key in request", Some(&named), named.len(), Some(&KEY), 32),
    ] {
        let out = case.output.then_some(&mut service);
        let status = open(case.request, case.request_len, case.key, case.key_len, out);
        assert_eq!(status, Status::InvalidArgument, "{}", case.name);
        assert_eq!(service, UNWRITTEN, "{}", case.name);
        assert_eq!(paths(&home.support), Vec::<PathBuf>::new(), "{}", case.name);
    }
}

/// One open call that the argument checks refuse.
struct Case<'a> {
    name: &'static str,
    request: Option<&'a [u8]>,
    request_len: usize,
    key: Option<&'a [u8]>,
    key_len: usize,
    /// Whether the call passes an output pointer.
    output: bool,
}
impl<'a> Case<'a> {
    fn new(
        name: &'static str,
        request: Option<&'a [u8]>,
        request_len: usize,
        key: Option<&'a [u8]>,
        key_len: usize,
    ) -> Self {
        Self {
            name,
            request,
            request_len,
            key,
            key_len,
            output: true,
        }
    }
    fn without_output(self) -> Self {
        Self {
            output: false,
            ..self
        }
    }
}

#[test]
fn cur_034_abi_handle_safety() {
    let _serial = serial();
    assert_eq!(currents_close_v1(0), Status::InvalidHandle);
    assert_eq!(currents_close_v1(u64::MAX), Status::InvalidHandle);

    let home = Home::new();
    let (status, created) = home.open("Create", &KEY);
    assert_eq!(status, Status::Ok);
    assert_eq!(currents_close_v1(created), Status::Ok);
    assert_eq!(currents_close_v1(created), Status::InvalidHandle);

    let mut seen = BTreeSet::from([created]);
    for _ in 0..10 {
        let (status, opened) = home.open("Open", &KEY);
        assert_eq!(status, Status::Ok);
        assert!(
            opened != 0 && seen.insert(opened),
            "handle {opened} repeated"
        );
        assert_eq!(currents_close_v1(opened), Status::Ok);
        assert_eq!(currents_close_v1(opened), Status::InvalidHandle);
    }
}

#[test]
fn cur_034_abi_status_values() {
    let values = [
        (Status::Ok, "Ok"),
        (Status::InvalidArgument, "InvalidArgument"),
        (Status::InvalidHandle, "InvalidHandle"),
        (Status::Refused, "Refused"),
        (Status::ServiceFailed, "ServiceFailed"),
        (Status::BufferTooSmall, "BufferTooSmall"),
        (Status::ResultUnknown, "ResultUnknown"),
    ];
    let header = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../include/currents.h"),
    )
    .unwrap();
    let mut after = 0;
    for (value, (status, name)) in values.into_iter().enumerate() {
        assert_eq!(status as i32, i32::try_from(value).unwrap(), "{name}");
        let line = format!("  CurrentsStatus_{name} = {value},\n");
        let at = header[after..]
            .find(&line)
            .unwrap_or_else(|| panic!("{line:?} missing or out of order:\n{header}"));
        after += at + line.len();
    }
    assert_eq!(header.matches("  CurrentsStatus_").count(), values.len());
}
