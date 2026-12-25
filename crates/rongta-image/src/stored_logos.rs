//! The logos for the printer's memory: the list to upload, and the copies of
//! the last upload on this PC.
//!
//! The printer replaces all slots on upload and cannot read them back.
//! Each filename records the set size so that any surviving logo reveals missing slots.
//!
//! The copies are in the user's profile. A program with administrator rights
//! must not use [`load`], [`save`] or [`remove`] when other programs of the
//! user run without them, because those could redirect the folder. See
//! `rongta_app::elevate::shares_profile_with_unelevated`.

use crate::logo;
use crate::options::ImageOptions;
use crate::raster::Raster;
use image::{codecs::png::PngDecoder, DynamicImage, ImageDecoder, ImageFormat, Limits};
use rongta_app::settings_file_name;
use rongta_escpos::rp332::{
    NvLogo, NV_LOGO_MAX_COUNT, NV_LOGO_MAX_DATA, NV_LOGO_MAX_HEIGHT_UNITS, NV_LOGO_MAX_WIDTH_UNITS,
};
use rongta_usb::UsbPrinter;
use std::fs::{self, File, Metadata, TryLockError};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_FOLDER_ENTRIES: usize = 256;

const MAX_WIDTH: u32 = NV_LOGO_MAX_WIDTH_UNITS as u32 * 8;
const MAX_HEIGHT: u32 = NV_LOGO_MAX_HEIGHT_UNITS as u32 * 8;
// A grayscale PNG needs eight samples per raster byte plus space for encoding overhead.
const MAX_FILE: u64 = NV_LOGO_MAX_DATA as u64 * 16;

/// How long a save or removal waits for other programs, twice at most.
/// Virus scanners and the search indexer open new files for a moment, and
/// Windows then refuses to rename or delete their folder. Together it is less
/// than another window waits for the lock.
const BUSY_WAIT: Duration = Duration::from_millis(2000);

/// One logo of a [`LogoList`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// For the user. The printer knows only the slot.
    pub name: String,
    pub width_bytes: u16,
    /// Whole rows of `width_bytes` bytes, high bit first, 1 = black.
    pub rows: Vec<u8>,
}

impl Entry {
    /// The dots of the logo, for example for [`Raster::warning`], a preview
    /// or a test print before the upload.
    pub fn to_raster(&self) -> Result<Raster, String> {
        Raster::from_rows(self.width_bytes, self.rows.clone())
    }
}

/// Logos in the order of the printer's slots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogoList {
    entries: Vec<Entry>,
}

fn padded_bytes(stride: usize, height: usize) -> usize {
    stride.saturating_mul(height.div_ceil(8)).saturating_mul(8)
}

fn check_bytes(total: usize) -> Result<(), String> {
    if total > NV_LOGO_MAX_DATA {
        return Err(format!(
            "The logos need {total} bytes including padding. The limit is {NV_LOGO_MAX_DATA} bytes. Resize or remove a logo."
        ));
    }
    Ok(())
}

fn check_count(count: usize) -> Result<(), String> {
    if count == 0 {
        return Err("The list has 0 logos. Add at least 1 logo before uploading.".into());
    }
    if count > NV_LOGO_MAX_COUNT {
        return Err(format!(
            "The list has {count} logos. Remove logos until at most {NV_LOGO_MAX_COUNT} remain."
        ));
    }
    Ok(())
}

/// A file name that is safe to show in one line.
fn display_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(80).collect()
}

impl LogoList {
    /// A list with a single logo.
    pub fn from_raster(name: &str, width_bytes: u16, rows: Vec<u8>) -> Result<Self, String> {
        let list = Self {
            entries: vec![Entry {
                name: name.into(),
                width_bytes,
                rows,
            }],
        };
        list.check_limits()?;
        Ok(list)
    }

    /// Index zero corresponds to printer slot one.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Append an image file, converted with the default options for the
    /// paper width.
    pub fn add(&mut self, path: &str, paper_width_mm: u32) -> Result<(), String> {
        self.add_with(path, &ImageOptions::for_paper(paper_width_mm))
    }

    /// Append an image file. The logo can be blank or nearly black, see
    /// [`Entry::to_raster`].
    pub fn add_with(&mut self, path: &str, options: &ImageOptions) -> Result<(), String> {
        // Before the work of decoding.
        self.check_room()?;
        let path = Path::new(path);
        let name = display_name(&path.file_name().unwrap_or_default().to_string_lossy());
        let img =
            logo::decode_file(path).map_err(|e| format!("Cannot open {name} as an image: {e}."))?;
        let raster = logo::convert(&img, options)
            .map_err(|e| format!("Cannot convert {name} to dots: {e}."))?;
        self.add_raster(&name, raster)
    }

    /// Append finished dots, so that the logo is exactly what a preview
    /// showed.
    pub fn add_raster(&mut self, name: &str, raster: Raster) -> Result<(), String> {
        self.check_room()?;
        self.entries.push(Entry {
            name: display_name(name),
            width_bytes: raster.width_bytes(),
            rows: raster.into_rows(),
        });
        if let Err(e) = self.check_limits() {
            self.entries.pop();
            return Err(e);
        }
        Ok(())
    }

    fn check_room(&self) -> Result<(), String> {
        if self.entries.len() >= NV_LOGO_MAX_COUNT {
            return Err(format!(
                "The list already holds {NV_LOGO_MAX_COUNT} logos. Remove one before adding another."
            ));
        }
        Ok(())
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.entries.len() {
            self.entries.remove(index);
        }
    }

    pub fn move_up(&mut self, index: usize) {
        if index > 0 && index < self.entries.len() {
            self.entries.swap(index, index - 1);
        }
    }

    pub fn move_down(&mut self, index: usize) {
        if index < self.entries.len().saturating_sub(1) {
            self.entries.swap(index, index + 1);
        }
    }

    /// Memory that the logos need in the printer.
    pub fn total_bytes(&self) -> usize {
        self.entries.iter().fold(0usize, |total, entry| {
            let stride = usize::from(entry.width_bytes);
            total.saturating_add(padded_bytes(
                stride,
                entry.rows.len().div_ceil(stride.max(1)),
            ))
        })
    }

    /// Whether the printer can store the list. An empty list is an error.
    pub fn check_limits(&self) -> Result<(), String> {
        check_count(self.entries.len())?;
        for (i, entry) in self.entries.iter().enumerate() {
            let slot = i + 1;
            let stride = usize::from(entry.width_bytes);
            if !(1..=NV_LOGO_MAX_WIDTH_UNITS).contains(&entry.width_bytes) {
                return Err(format!(
                    "Logo {slot} has a width of {stride} bytes. Resize it to between 1 and {NV_LOGO_MAX_WIDTH_UNITS} bytes per row."
                ));
            }
            if !entry.rows.len().is_multiple_of(stride) {
                return Err(format!(
                    "Logo {slot} has an incomplete row. Import the image again."
                ));
            }
            let height = entry.rows.len() / stride;
            if !(1..=MAX_HEIGHT as usize).contains(&height) {
                return Err(format!(
                    "Logo {slot} is {height} dots tall. Resize it to between 1 and {MAX_HEIGHT} dots tall."
                ));
            }
        }
        check_bytes(self.total_bytes())
    }

    /// The logos as the upload command needs them.
    pub fn to_nv_logos(&self) -> Result<Vec<NvLogo>, String> {
        self.check_limits()?;
        self.entries
            .iter()
            .map(|e| {
                NvLogo::from_raster(e.width_bytes, &e.rows)
                    .map_err(|err| format!("Cannot encode the logo. {err}"))
            })
            .collect()
    }
}

fn printer_folder(port: &str) -> io::Result<String> {
    let file = settings_file_name(port);
    let stem = file.strip_suffix(".ini").unwrap_or(&file);
    if matches!(stem, "" | "." | "..")
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
    {
        return Err(io::Error::other("The printer folder name is invalid."));
    }
    // Windows recognizes device names even when an extension follows the name.
    let base = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let device = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.ends_with(|c: char| c.is_ascii_digit()));
    Ok(if device {
        format!("_{stem}")
    } else if stem.ends_with('.') {
        format!("{stem}_")
    } else {
        stem.to_owned()
    })
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    let info = match fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("The path contains a reparse point."));
        }
    }
    if info.is_symlink() {
        return Err(io::Error::other("The path contains a symbolic link."));
    }
    Ok(Some(info))
}

fn directory(path: &Path) -> io::Result<bool> {
    match metadata(path)? {
        None => Ok(false),
        Some(m) if m.is_dir() => Ok(true),
        Some(_) => Err(io::Error::other("The logo folder must be a directory.")),
    }
}

fn is_busy(e: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    // Renaming a folder with an open file gives "access is denied". On network
    // drives a deleted file can stay in its folder until it is closed.
    matches!(
        e.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::DirectoryNotEmpty
    ) || (cfg!(windows)
        && matches!(
            e.raw_os_error(),
            Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
        ))
}

/// Repeat `operation` until `deadline` while another program has a file open.
fn while_busy(deadline: Instant, mut operation: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    loop {
        match operation() {
            Err(e) if is_busy(&e) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(75));
            }
            result => return result,
        }
    }
}

/// What [`Store::open`] does when it cannot delete what an interrupted save
/// left behind.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leftovers {
    /// Go on. Enough for reading, because the current set is complete.
    Tolerate,
    /// Fail. An old set that stays while the current one is removed would
    /// come back at the next start.
    MustGo,
}

struct Store {
    current: PathBuf,
    backup: PathBuf,
    staging: PathBuf,
    _lock: File,
}

fn lock_with_timeout(file: &File, timeout: Duration) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::Error(e)) => return Err(e),
            Err(TryLockError::WouldBlock) => {}
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Another Wrongta program or window is using the saved logos.",
            ));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(25)));
    }
}

impl Store {
    fn open(settings: &Path, port: &str, leftovers: Leftovers) -> io::Result<Option<Self>> {
        let root = settings.join("logos");
        if !directory(&root)? {
            return Ok(None);
        }
        // Recovery and replacement must exclude other instances until the operation ends.
        let lock_path = root.join(".lock");
        if metadata(&lock_path)?.is_some_and(|m| !m.is_file()) {
            return Err(io::Error::other("The logo lock must be a regular file."));
        }
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock_with_timeout(&lock, Duration::from_secs(5))?;
        let name = printer_folder(port)?;
        // The underscore keeps these suffixes outside the printer token alphabet.
        let store = Self {
            current: root.join(&name),
            backup: root.join(format!("{name}._old")),
            staging: root.join(format!("{name}._new")),
            _lock: lock,
        };
        let discard = |folder: &Path| match fs::remove_dir_all(folder) {
            Err(_) if leftovers == Leftovers::Tolerate => Ok(()),
            result => result,
        };
        if directory(&store.backup)? {
            if directory(&store.current)? {
                discard(&store.backup)?;
            } else {
                fs::rename(&store.backup, &store.current)?;
            }
        }
        if directory(&store.staging)? {
            discard(&store.staging)?;
        }
        Ok(Some(store))
    }

    fn replace(&self, write: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
        fs::create_dir(&self.staging).map_err(storage_error)?;
        write(&self.staging)?;
        let previous = directory(&self.current).map_err(storage_error)?;
        let deadline = Instant::now() + BUSY_WAIT;
        let rename = |from: &Path, to: &Path| while_busy(deadline, || fs::rename(from, to));
        if previous {
            rename(&self.current, &self.backup).map_err(storage_error)?;
        }
        if let Err(e) = rename(&self.staging, &self.current) {
            if previous {
                // If rollback fails, the next open restores the intact backup.
                while_busy(Instant::now() + BUSY_WAIT, || {
                    fs::rename(&self.backup, &self.current)
                })
                .map_err(storage_error)?;
            }
            return Err(storage_error(e));
        }
        if previous {
            // The new set is in place, so the next open can retry cleanup if a file is busy.
            let _ = fs::remove_dir_all(&self.backup);
        }
        Ok(())
    }
}

fn storage_error(e: io::Error) -> String {
    format!("Cannot access the saved logos. {e}")
}

fn logo_filename(slot: usize, total: usize) -> String {
    format!("{slot:02}-of-{total:02}.png")
}

/// Replace the copies for a printer. Call it after the printer has accepted
/// the list. When it fails, the previous copies stay, and it can be called
/// again without another upload.
pub fn save(settings_dir: &Path, port_name: &str, list: &LogoList) -> Result<(), String> {
    fs::create_dir_all(settings_dir.join("logos")).map_err(storage_error)?;
    let store = Store::open(settings_dir, port_name, Leftovers::MustGo)
        .map_err(storage_error)?
        .ok_or("The logo folder disappeared during saving.")?;
    list.check_limits()?;
    store.replace(|dir| {
        for (i, entry) in list.entries.iter().enumerate() {
            let name = logo_filename(i + 1, list.entries.len());
            let img = entry.to_raster()?.to_image();
            let mut file = File::create_new(dir.join(&name)).map_err(storage_error)?;
            img.write_to(&mut file, ImageFormat::Png)
                .map_err(|e| format!("Cannot write {name}. {e}"))?;
            file.sync_all().map_err(storage_error)?;
        }
        Ok(())
    })
}

/// Delete the copies for a printer. Call it after the printer's memory was
/// cleared.
pub fn remove(settings_dir: &Path, port_name: &str) -> Result<(), String> {
    let store = Store::open(settings_dir, port_name, Leftovers::MustGo).map_err(storage_error)?;
    if let Some(store) = store {
        if directory(&store.current).map_err(storage_error)? {
            let deadline = Instant::now() + BUSY_WAIT;
            while_busy(deadline, || fs::rename(&store.current, &store.staging))
                .and_then(|()| while_busy(deadline, || fs::remove_dir_all(&store.staging)))
                .map_err(storage_error)?;
        }
    }
    Ok(())
}

fn read_png(path: &Path, info: &Metadata, used: usize) -> Result<(u16, Vec<u8>), String> {
    if !info.is_file() {
        return Err("Each logo must be a regular file.".into());
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(storage_error)?;
    let info = file.metadata().map_err(storage_error)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut attrs = BY_HANDLE_FILE_INFORMATION::default();
        // The file owns a live handle and the output buffer has the required layout.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut attrs) } == 0 {
            return Err(storage_error(io::Error::last_os_error()));
        }
        if attrs.nNumberOfLinks != 1 || attrs.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("Replace the link with a regular file.".into());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if info.nlink() != 1 {
            return Err("Replace the hard link with a regular file.".into());
        }
    }
    if info.len() > MAX_FILE {
        return Err(format!(
            "The file has {} bytes. Reduce its size to at most {MAX_FILE} bytes.",
            info.len()
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(storage_error)?;
    // The decoder can finish reading pixels before it reaches the final PNG chunk.
    if bytes.len() > MAX_FILE as usize || !bytes.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82") {
        return Err("Restore a complete PNG file within the size limit.".into());
    }
    // The first PNG chunk stores width and height as big-endian integers.
    if let Some([a, b, c, d, e, f, g, h]) = bytes.get(16..24) {
        let width = u32::from_be_bytes([*a, *b, *c, *d]);
        let height = u32::from_be_bytes([*e, *f, *g, *h]);
        if width > MAX_WIDTH || height > MAX_HEIGHT {
            return Err(format!(
                "The image measures {width} by {height} dots. Resize it to at most {MAX_WIDTH} by {MAX_HEIGHT} dots."
            ));
        }
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_WIDTH);
    limits.max_image_height = Some(MAX_HEIGHT);
    limits.max_alloc = Some(MAX_FILE * 8);
    let invalid = |_| "Restore a valid PNG image.".to_owned();
    let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits).map_err(|_| {
        format!("Choose a valid PNG up to {MAX_WIDTH} dots wide and {MAX_HEIGHT} dots tall.")
    })?;
    if decoder.is_apng().map_err(invalid)? {
        return Err("Use a single image without animation.".into());
    }
    let (width, height) = decoder.dimensions();
    let stride = width.div_ceil(8) as usize;
    check_bytes(used + padded_bytes(stride, height as usize))?;
    // Preserve all sixteen bits so that near-white samples cannot round to white.
    let pixels = DynamicImage::from_decoder(decoder)
        .map_err(invalid)?
        .into_rgba16();
    let mut rows = vec![0; stride * height as usize];
    for (x, y, pixel) in pixels.enumerate_pixels() {
        match pixel.0 {
            [0, 0, 0, 65535] => rows[y as usize * stride + x as usize / 8] |= 0x80 >> (x % 8),
            [65535, 65535, 65535, 65535] => (),
            _ => return Err("Use only opaque black and white pixels.".into()),
        }
    }
    Ok((stride as u16, rows))
}

fn parse_logo_name(name: &str) -> Option<(usize, usize)> {
    fn number(field: &str) -> Option<usize> {
        if field.len() != 2 || !field.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        field.parse().ok().filter(|&n| n > 0)
    }

    let (slot, total) = name.strip_suffix(".png")?.split_once("-of-")?;
    Some((number(slot)?, number(total)?))
}

fn saved_count(dir: &Path) -> Result<usize, String> {
    let mut first = None;
    for (index, entry) in fs::read_dir(dir).map_err(storage_error)?.enumerate() {
        let mut name = entry.map_err(storage_error)?.file_name();
        if index >= MAX_FOLDER_ENTRIES {
            return Err(format!(
                "The saved logo folder exceeds the limit of {MAX_FOLDER_ENTRIES} entries."
            ));
        }
        if cfg!(windows) {
            name.make_ascii_lowercase();
        }
        let Some((slot, total)) = name.to_str().and_then(parse_logo_name) else {
            continue;
        };
        let name = logo_filename(slot, total);
        if total > NV_LOGO_MAX_COUNT {
            return Err(format!(
                "{name} specifies {total} logos, which exceeds the limit of {NV_LOGO_MAX_COUNT}."
            ));
        }
        let (first_slot, expected) = *first.get_or_insert((slot, total));
        if total != expected {
            let previous = logo_filename(first_slot, expected);
            return Err(format!(
                "{previous} and {name} specify different totals. Restore files from a single set."
            ));
        }
        if slot > total {
            return Err(format!(
                "{name} specifies slot {slot} beyond the declared total of {total}."
            ));
        }
    }
    first
        .map(|(_, total)| total)
        .ok_or_else(|| "The saved logo folder holds no logo files.".into())
}

/// The copies of the last upload for a printer, or an empty list if there are
/// none. See [`other_identity_copies`] for that case.
pub fn load(settings_dir: &Path, port_name: &str) -> Result<LogoList, String> {
    let mut list = LogoList::default();
    let store = Store::open(settings_dir, port_name, Leftovers::Tolerate).map_err(storage_error)?;
    let Some(store) = store else {
        return Ok(list);
    };
    if !directory(&store.current).map_err(storage_error)? {
        return Ok(list);
    }
    let total = saved_count(&store.current)?;
    for slot in 1..=total {
        let name = logo_filename(slot, total);
        let path = store.current.join(&name);
        let Some(info) = metadata(&path).map_err(|e| format!("Cannot inspect {name}. {e}"))? else {
            return Err(format!(
                "Restore the missing file {name} to complete the logo set."
            ));
        };
        let (width_bytes, rows) = read_png(&path, &info, list.total_bytes())
            .map_err(|e| format!("Cannot load {name}. {e}"))?;
        list.entries.push(Entry {
            name: format!("Logo {slot}"),
            width_bytes,
            rows,
        });
    }
    Ok(list)
}

/// Copies that are saved under another name of a printer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtherCopies {
    /// The name for [`load`].
    pub port_name: String,
    pub folder: PathBuf,
}

/// Copies saved for `printer` under its other name, if it has none under the
/// current one. A printer is named after its serial number, but after its USB
/// connection while another printer with the same serial number is connected
/// or when its serial number cannot be read. In that last case the other name
/// is unknown, so the result is `None`.
///
/// The copies can belong to that other printer, so show where they are and
/// load them only if the user says so. The list then counts as not uploaded.
pub fn other_identity_copies(settings_dir: &Path, printer: &UsbPrinter) -> Option<OtherCopies> {
    let folder = |port_name: &str| {
        let folder = settings_dir
            .join("logos")
            .join(printer_folder(port_name).ok()?);
        directory(&folder).ok()?.then_some(folder)
    };
    if folder(&printer.port_name).is_some() {
        return None;
    }
    [printer.serial_id(), Some(printer.instance_id())]
        .into_iter()
        .flatten()
        .map(|id| id.port_name())
        .filter(|port_name| *port_name != printer.port_name)
        .find_map(|port_name| {
            let folder = folder(&port_name)?;
            Some(OtherCopies { port_name, folder })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::RasterWarning;
    use image::{GrayImage, Luma};

    struct Temp(PathBuf);

    impl Temp {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("wrongta-logos-{tag}-{}", std::process::id()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn folder(&self, port: &str) -> PathBuf {
            self.0.join("logos").join(printer_folder(port).unwrap())
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample(value: u8) -> LogoList {
        LogoList::from_raster("sample.png", 1, vec![value]).unwrap()
    }

    #[test]
    fn load_waits_for_another_printer_to_release_the_lock() {
        let temp = Temp::new("release");
        save(&temp.0, "a", &sample(1)).unwrap();
        let holder = Store::open(&temp.0, "b", Leftovers::MustGo)
            .unwrap()
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(75));
            drop(holder);
        });
        let result = load(&temp.0, "a");
        release.join().unwrap();
        assert_eq!(result.unwrap().entries[0].rows, [1]);
    }

    #[test]
    fn busy_lock_times_out() {
        let temp = Temp::new("busy");
        let path = temp.0.join(".lock");
        let holder = File::create_new(&path).unwrap();
        holder.try_lock().unwrap();
        let waiter = File::options().read(true).write(true).open(path).unwrap();
        let timeout = Duration::from_millis(40);
        let start = Instant::now();
        let error = lock_with_timeout(&waiter, timeout).unwrap_err();
        assert!(start.elapsed() >= timeout);
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(
            error.to_string(),
            "Another Wrongta program or window is using the saved logos."
        );
    }

    #[test]
    fn existing_empty_folder_reports_missing_logos() {
        let temp = Temp::new("empty");
        fs::create_dir_all(temp.folder("a")).unwrap();
        assert_eq!(
            load(&temp.0, "a").unwrap_err(),
            "The saved logo folder holds no logo files."
        );
    }

    #[test]
    fn unrelated_files_do_not_form_a_logo_set() {
        let temp = Temp::new("foreign");
        let dir = temp.folder("a");
        fs::create_dir_all(&dir).unwrap();
        for name in [
            "extra.png",
            "00-of-01.png",
            "01-of-00.png",
            "+1-of-01.png",
            "01-of-01.png.bak",
        ] {
            fs::write(dir.join(name), []).unwrap();
        }
        assert_eq!(
            load(&temp.0, "a").unwrap_err(),
            "The saved logo folder holds no logo files."
        );
    }

    #[test]
    fn folder_limit_counts_unrelated_entries() {
        let temp = Temp::new("limit");
        save(&temp.0, "a", &sample(1)).unwrap();
        let dir = temp.folder("a");
        for index in 1..MAX_FOLDER_ENTRIES {
            fs::write(dir.join(index.to_string()), []).unwrap();
        }
        assert_eq!(load(&temp.0, "a").unwrap().entries.len(), 1);
        fs::write(dir.join("extra"), []).unwrap();
        assert_eq!(
            load(&temp.0, "a").unwrap_err(),
            format!("The saved logo folder exceeds the limit of {MAX_FOLDER_ENTRIES} entries.")
        );
    }

    #[test]
    fn round_trip_preserves_dots_and_slot_order() {
        let temp = Temp::new("order");
        let mut list = LogoList::default();
        for (w, h) in [(10, 1), (16, 9), (576, 12), (800, 16)] {
            let path = temp.0.join(format!("{w}.png"));
            GrayImage::new(w, h).save(&path).unwrap();
            list.add(path.to_str().unwrap(), 80).unwrap();
        }
        assert_eq!(list.entries()[0].rows, [255, 192]);
        assert_eq!(list.entries()[3].width_bytes, 72);
        list.move_down(0);
        list.move_up(3);
        list.remove(2);
        for i in [3, usize::MAX] {
            list.move_up(i);
            list.move_down(i);
            list.remove(i);
        }
        list.move_up(0);
        list.move_down(2);
        assert_eq!(
            list.entries()
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            ["16.png", "10.png", "576.png"]
        );
        save(&temp.0, "a", &list).unwrap();
        let dir = temp.folder("a");
        for name in ["extra.png", "01.png", "1-of-03.png", "01-of-03.png.bak"] {
            fs::write(dir.join(name), b"ignored").unwrap();
        }
        let image = image::open(dir.join("02-of-03.png")).unwrap().to_luma8();
        assert_eq!(image.dimensions(), (16, 1));
        assert_eq!(image.get_pixel(9, 0), &Luma([0]));
        assert_eq!(image.get_pixel(10, 0), &Luma([255]));
        let loaded = load(&temp.0, "a").unwrap();
        assert_eq!(
            loaded
                .entries()
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            ["Logo 1", "Logo 2", "Logo 3"]
        );
        let command = |logos: &LogoList| {
            rongta_escpos::rp332::nv_logo_define(&logos.to_nv_logos().unwrap()).unwrap()
        };
        assert_eq!(command(&loaded), command(&list));
        assert_eq!(loaded.total_bytes(), 2 * 16 + 2 * 8 + 72 * 16);
        save(&temp.0, "a", &sample(1)).unwrap();
        assert!(!dir.join("02-of-03.png").exists());
    }

    #[test]
    fn limits_include_vertical_padding() {
        assert!(LogoList::default().check_limits().is_err());
        let mut list = sample(1);
        list.entries[0].width_bytes = 32;
        list.entries[0].rows = vec![0; NV_LOGO_MAX_DATA];
        list.check_limits().unwrap();
        list.entries[0].rows.extend([0; 32]);
        let err = list.check_limits().unwrap_err();
        assert!(err.contains("65792") && err.contains("65536"));
        list.entries[0].width_bytes = 73;
        assert!(list.check_limits().unwrap_err().contains("73"));
        list.entries[0].width_bytes = 1;
        list.entries[0].rows.resize(2305, 0);
        assert!(list.check_limits().unwrap_err().contains("2305"));
    }

    #[test]
    fn printer_paths_stay_separate() {
        let temp = Temp::new("paths");
        let ports = [
            "",
            ".",
            "../a",
            r"..\a",
            "..",
            "a:b",
            "CON",
            "NUL.png",
            "LPT1.log",
            "COM3.txt",
            "RongtaUSB PORT:A.",
            "RongtaUSB PORT:A",
        ];
        for (i, port) in ports.iter().enumerate() {
            let name = printer_folder(port).unwrap();
            assert!(!matches!(name.as_str(), "" | "." | ".."));
            let mut components = Path::new(&name).components();
            assert_eq!(
                components.next(),
                Some(std::path::Component::Normal(name.as_ref()))
            );
            assert_eq!(components.next(), None);
            save(&temp.0, port, &sample(i as u8)).unwrap();
        }
        for (i, port) in ports.iter().enumerate() {
            assert_eq!(load(&temp.0, port).unwrap().entries[0].rows, [i as u8]);
            remove(&temp.0, port).unwrap();
            assert!(load(&temp.0, port).unwrap().entries.is_empty());
        }
    }

    #[test]
    fn damaged_or_oversized_slot_rejects_entire_set() {
        let temp = Temp::new("damage");
        let mut list = sample(1);
        list.entries.push(list.entries[0].clone());
        save(&temp.0, "a", &list).unwrap();
        let dir = temp.folder("a");
        let path = dir.join("02-of-02.png");
        let rejected = || assert!(load(&temp.0, "a").unwrap_err().contains("02-of-02.png"));
        fs::write(&path, b"damaged").unwrap();
        rejected();
        File::create(&path).unwrap().set_len(MAX_FILE + 1).unwrap();
        rejected();
        GrayImage::from_pixel(1, 1, Luma([254]))
            .save(&path)
            .unwrap();
        rejected();
        GrayImage::new(MAX_WIDTH + 1, 1).save(&path).unwrap();
        rejected();
        GrayImage::new(1, MAX_HEIGHT + 1).save(&path).unwrap();
        rejected();
        GrayImage::new(MAX_WIDTH, 1000).save(&path).unwrap();
        rejected();
        fs::remove_file(&path).unwrap();
        fs::copy(dir.join("01-of-02.png"), dir.join("other.png")).unwrap();
        fs::hard_link(dir.join("other.png"), &path).unwrap();
        rejected();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        rejected();
        #[cfg(unix)]
        {
            fs::remove_dir(&path).unwrap();
            std::os::unix::fs::symlink(dir.join("01-of-02.png"), &path).unwrap();
            rejected();
        }
    }

    #[test]
    fn missing_first_middle_or_last_file_rejects_the_set() {
        let temp = Temp::new("gap");
        let mut list = sample(1);
        list.entries.resize(3, list.entries[0].clone());
        for name in ["01-of-03.png", "02-of-03.png", "03-of-03.png"] {
            save(&temp.0, "a", &list).unwrap();
            fs::remove_file(temp.folder("a").join(name)).unwrap();
            assert!(load(&temp.0, "a").unwrap_err().contains(name));
        }
    }

    #[test]
    fn mixed_totals_identify_both_files() {
        let temp = Temp::new("mixed");
        save(&temp.0, "a", &sample(1)).unwrap();
        let dir = temp.folder("a");
        fs::copy(dir.join("01-of-01.png"), dir.join("02-of-02.png")).unwrap();
        let error = load(&temp.0, "a").unwrap_err();
        assert!(error.contains("01-of-01.png") && error.contains("02-of-02.png"));
    }

    #[test]
    fn slot_cannot_exceed_the_declared_total() {
        let temp = Temp::new("slot");
        save(&temp.0, "a", &sample(1)).unwrap();
        let dir = temp.folder("a");
        fs::copy(dir.join("01-of-01.png"), dir.join("02-of-01.png")).unwrap();
        assert!(load(&temp.0, "a").unwrap_err().contains("02-of-01.png"));
    }

    #[test]
    fn declared_total_must_fit_the_printer() {
        let temp = Temp::new("count");
        let mut list = sample(1);
        list.entries.resize(64, list.entries[0].clone());
        save(&temp.0, "a", &list).unwrap();
        let dir = temp.folder("a");
        let excess = dir.join("01-of-65.png");
        fs::copy(dir.join("01-of-64.png"), &excess).unwrap();
        let error = load(&temp.0, "a").unwrap_err();
        assert!(error.contains("01-of-65.png") && error.contains("64"));
        fs::remove_file(excess).unwrap();
        let mut list = load(&temp.0, "a").unwrap();
        assert_eq!(list.entries().len(), 64);
        assert_eq!(
            list.add("extra.png", 80).unwrap_err(),
            "The list already holds 64 logos. Remove one before adding another."
        );
        assert_eq!(list.entries().len(), 64);
    }

    #[test]
    fn failed_writes_and_interrupted_replacements_preserve_a_complete_set() {
        let temp = Temp::new("recovery");
        save(&temp.0, "a", &sample(1)).unwrap();
        let store = Store::open(&temp.0, "a", Leftovers::MustGo)
            .unwrap()
            .unwrap();
        let result = store.replace(|dir| {
            fs::write(dir.join("01-of-01.png"), b"partial").unwrap();
            Err("The write failed.".into())
        });
        assert!(result.is_err());
        let Store {
            current,
            backup,
            staging,
            _lock,
        } = store;
        drop(_lock);
        let first = || load(&temp.0, "a").unwrap().entries[0].rows[0];
        assert_eq!(first(), 1);
        assert!(!staging.exists());
        fs::rename(&current, &backup).unwrap();
        fs::create_dir(&staging).unwrap();
        assert_eq!(first(), 1);
        assert!(!backup.exists() && !staging.exists());
        fs::rename(&current, &backup).unwrap();
        fs::create_dir(&staging).unwrap();
        save(&temp.0, "a", &sample(2)).unwrap();
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("01-of-01.png"), b"obsolete").unwrap();
        assert_eq!(first(), 2);
        assert!(!backup.exists());
    }

    #[test]
    fn rejected_files_are_named_with_the_reason() {
        let temp = Temp::new("reasons");
        let path = temp.0.join("shop.webp");
        fs::write(&path, b"RIFF\x04\0\0\0WEBPVP8 ").unwrap();
        let mut list = LogoList::default();
        assert_eq!(
            list.add(path.to_str().unwrap(), 80).unwrap_err(),
            "Cannot open shop.webp as an image: it is not a PNG, JPEG or BMP file."
        );
        let path = temp.0.join("roll.png");
        GrayImage::new(8, 8001).save(&path).unwrap();
        let error = list.add(path.to_str().unwrap(), 80).unwrap_err();
        assert!(error.starts_with("Cannot convert roll.png to dots: "));
        assert!(error.contains("8001 dots tall"), "{error}");
        GrayImage::new(8, 2305).save(&path).unwrap();
        let error = list.add(path.to_str().unwrap(), 80).unwrap_err();
        assert!(error.contains("2305 dots tall"), "{error}");
        assert!(list.entries().is_empty());
    }

    #[test]
    fn options_and_previews_reach_the_list() {
        let temp = Temp::new("options");
        let path = temp.0.join("light.png");
        GrayImage::from_pixel(16, 8, Luma([200]))
            .save(&path)
            .unwrap();
        let path = path.to_str().unwrap();
        let mut list = LogoList::default();
        // A blank logo can be intended, so it is only reported.
        list.add(path, 80).unwrap();
        let warning = |list: &LogoList, index: usize| {
            let raster = list.entries()[index].to_raster().unwrap();
            raster.warning()
        };
        assert_eq!(warning(&list, 0), Some(RasterWarning::Blank));
        let options = ImageOptions {
            dither: crate::Dither::Ordered,
            ..ImageOptions::default()
        };
        list.add_with(path, &options).unwrap();
        assert_eq!(warning(&list, 1), None);
        let raster = logo::convert(&logo::load(path).unwrap(), &options).unwrap();
        list.add_raster("light\n.png", raster).unwrap();
        assert_eq!(list.entries()[2], list.entries()[1]);
    }

    #[test]
    fn a_busy_folder_is_tried_again() {
        let mut attempts = 0;
        let deadline = Instant::now() + Duration::from_secs(60);
        while_busy(deadline, || {
            attempts += 1;
            if attempts < 3 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(attempts, 3);
        // Other errors and the end of the time are final.
        for (deadline, kind) in [
            (deadline, io::ErrorKind::NotFound),
            (Instant::now(), io::ErrorKind::PermissionDenied),
        ] {
            let mut attempts = 0;
            let error = while_busy(deadline, || {
                attempts += 1;
                Err(kind.into())
            });
            assert_eq!(error.unwrap_err().kind(), kind);
            assert_eq!(attempts, 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn saving_and_removing_wait_for_a_busy_folder() {
        use std::os::unix::fs::PermissionsExt;
        let temp = Temp::new("busy-folder");
        save(&temp.0, "a", &sample(1)).unwrap();
        save(&temp.0, "b", &sample(2)).unwrap();
        let root = temp.0.join("logos");
        // Without write access to the parent, renaming fails as it does on
        // Windows while a file is open. An administrator is not held up.
        let block = || {
            let allow = |root: &Path, mode| {
                fs::set_permissions(root, fs::Permissions::from_mode(mode)).unwrap();
            };
            let root = root.clone();
            allow(&root, 0o555);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                allow(&root, 0o755);
            })
        };
        let store = Store::open(&temp.0, "a", Leftovers::MustGo)
            .unwrap()
            .unwrap();
        let mut release = None;
        let result = store.replace(|dir| {
            let new = root.join(printer_folder("b").unwrap());
            fs::copy(new.join("01-of-01.png"), dir.join("01-of-01.png")).unwrap();
            release = Some(block());
            Ok(())
        });
        release.unwrap().join().unwrap();
        result.unwrap();
        drop(store);
        assert_eq!(load(&temp.0, "a").unwrap().entries[0].rows, [2]);

        let release = block();
        let result = remove(&temp.0, "a");
        release.join().unwrap();
        result.unwrap();
        assert!(load(&temp.0, "a").unwrap().entries().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_leftover_that_cannot_be_deleted_does_not_hide_the_logos() {
        use std::os::unix::fs::PermissionsExt;
        let temp = Temp::new("leftover");
        save(&temp.0, "a", &sample(1)).unwrap();
        let name = printer_folder("a").unwrap();
        for suffix in ["._old", "._new"] {
            let leftover = temp.0.join("logos").join(format!("{name}{suffix}"));
            fs::create_dir(&leftover).unwrap();
            fs::write(leftover.join("01-of-01.png"), b"obsolete").unwrap();
            let allow = |mode| {
                fs::set_permissions(&leftover, fs::Permissions::from_mode(mode)).unwrap();
            };
            allow(0o555);
            let loaded = load(&temp.0, "a");
            // The administrator of a Linux system can delete it all the same.
            if leftover.exists() {
                let results = [save(&temp.0, "a", &sample(2)), remove(&temp.0, "a")];
                allow(0o755);
                assert!(results.iter().all(Result::is_err));
                fs::remove_dir_all(&leftover).unwrap();
            }
            assert_eq!(loaded.unwrap(), load(&temp.0, "a").unwrap());
            assert_eq!(load(&temp.0, "a").unwrap().entries[0].rows, [1]);
        }
    }

    #[test]
    fn copies_under_the_other_name_are_found_but_not_loaded() {
        let temp = Temp::new("names");
        let id = rongta_usb::Ieee1284Id::parse("MFG:RONGTA;MDL:RP332;SN:SAME;");
        let mut printer = UsbPrinter::new(
            "path".into(),
            "5&2a5d1e1&0&1".into(),
            0x0FE6,
            0x811E,
            Some(&id),
        );
        let by_serial = printer.port_name.clone();
        let by_instance = printer.instance_id().port_name();
        assert_ne!(by_serial, by_instance);
        assert_eq!(other_identity_copies(&temp.0, &printer), None);
        save(&temp.0, &by_serial, &sample(7)).unwrap();
        assert_eq!(other_identity_copies(&temp.0, &printer), None);

        // A second printer with the same serial number is connected.
        printer.port_name = by_instance.clone();
        printer.serial_conflict = true;
        assert!(load(&temp.0, &by_instance).unwrap().entries().is_empty());
        let other = other_identity_copies(&temp.0, &printer).unwrap();
        assert_eq!(other.port_name, by_serial);
        assert!(other.folder.join("01-of-01.png").is_file());
        assert_eq!(
            load(&temp.0, &other.port_name).unwrap().entries[0].rows,
            [7]
        );
        save(&temp.0, &by_instance, &sample(8)).unwrap();
        assert_eq!(other_identity_copies(&temp.0, &printer), None);
    }
}
