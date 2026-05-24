use elf::endian::AnyEndian;
use elf::section::SectionHeader;
use elf::ElfStream;
use std::collections::BTreeMap;
use std::ffi::{CStr, OsStr, OsString};
use std::fs::File;
use std::path::{Path, PathBuf};

pub mod write;

pub struct ElfArchive {
    path: PathBuf,
    file: ElfStream<AnyEndian, File>,
    /// Indicates the archive root directory
    root: Option<usize>,
    files: BTreeMap<OsString, SectionHeader>,
}

impl ElfArchive {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let f = File::open(&path).map_err(Error::FailedToOpen)?;
        let mut elf: ElfStream<AnyEndian,_> = ElfStream::open_stream(f).map_err(Error::FailedToRead)?;

        let strings_header = elf.section_headers()[elf.ehdr.e_shstrndx as usize];

        let (strings, None) = elf.section_data(&strings_header).map_err(Error::NoStrings)? else {
            panic!("No compression support yet")
        };
        let strings = Vec::from(strings);
        let mut files = BTreeMap::new();
        let mut root = None;

        for (sh_num, section) in elf.section_headers().iter().enumerate().filter(|(_,sh)| {
            // Filter out all unimportant sections.
            matches!(sh.sh_type, abi::SHT_AR_FILE..abi::SHT_AR_LAST)
        }) {

            let string = match section.sh_type {
                abi::SHT_AR_ROOT => {
                    root = Some(sh_num);
                    OsString::from("/")
                },
                _ => {
                    use std::os::unix::ffi::OsStrExt;
                    let Some(str_raw) = strings.get(section.sh_name as usize..).and_then(|e| CStr::from_bytes_until_nul(e).ok()) else {
                        eprintln!("Failed to get section name string");
                        return Err(Error::FileMalformed(None))
                    };
                    OsStr::from_bytes(str_raw.to_bytes()).to_os_string()
                }
            };

            files.insert(string, *section);
        }

        Ok(
            ElfArchive {
                file: elf,
                path: PathBuf::from(path.as_ref()),
                root,
                files,
            }
        )
    }

    pub fn get_file(&'_ mut self, f_name: &OsStr) -> Option<ArchiveFile<'_>> {
        let shdr = self.files.get(f_name)?;
        let (t, None) = self.file.section_data(shdr).inspect_err(|e| eprintln!("Failed to get file `{:?}`: {e:?}", f_name)).ok()? else {
            panic!("No compression support yet")
        };
        Some(
            ArchiveFile {
                header: shdr.into(),
                data: t,
            }
        )
    }

    /// Returns all file names in the archive.
    pub fn list(&self) -> impl Iterator<Item=&OsString> {
        self.files.keys()
    }

    pub fn filename(&self) -> &Path {
        self.path.as_path()
    }
}

pub struct ArchiveFile<'a> {
    header: ArchiveHeader,
    data: &'a [u8]
}

impl std::ops::Deref for ElfArchive {
    type Target = ElfStream<AnyEndian, File>;
    fn deref(&self) -> &Self::Target {
        &self.file
    }
}

pub struct ArchiveHeader {
    _sh_name: u32,
    pub sh_type: u32,
    _sh_flags: u64,
    pub file_owner: libc::uid_t,
    pub file_group: libc::gid_t, // Not supported on elf32, use current group instead
    _sh_offset: u64,
    _sh_size: u64,
    _sh_link: u32, // Unallocated
    _sh_info: u32,
    _sh_addralign: u64, // Unused, truncated in elf32
    _sh_entsize: u64, // Only bottom byte is used. Must be 4 or 8 in when `sh_type` is SHT_AR_DIR
}

impl ArchiveFile<'_> {
    /// Returns the file uid/gid.
    pub const fn owner(&self) -> (libc::uid_t, libc::gid_t) {
        (self.header.file_owner, self.header.file_group)
    }

    /// Returns the file data.
    pub fn data(&'_ self) -> std::borrow::Cow<'_, [u8]> {
        std::borrow::Cow::from(self.data)
    }

    pub fn header(&self) -> &ArchiveHeader {
        &self.header
    }
}

impl From<&SectionHeader> for ArchiveHeader {
    fn from(sh: &SectionHeader) -> Self {

        Self {
            _sh_name: sh.sh_name,
            sh_type: sh.sh_type,
            _sh_flags: sh.sh_flags,
            file_owner: sh.sh_addr as libc::uid_t,
            file_group: (sh.sh_addr >> libc::gid_t::BITS) as libc::gid_t,
            _sh_offset: sh.sh_offset,
            _sh_size: sh.sh_size,
            _sh_link: sh.sh_link,
            _sh_info: sh.sh_info,
            _sh_addralign: sh.sh_addralign,
            _sh_entsize: sh.sh_entsize,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    FailedToOpen(std::io::Error),
    FailedToRead(elf::ParseError),
    NoStrings(elf::ParseError),
    FileMalformed(Option<elf::ParseError>),
}

#[cfg(test)]
mod tests {
    use crate::abi::SHT_AR_FILE;
    use crate::ElfArchive;
    use std::ffi::OsStr;
    use std::fs;
    use std::fs::File;

    const TEST_FILE: &str = "tests/resc/bash";
    const SMOLSPITE_NAME: &str = "smolspite.ppm";

    #[test]
    fn test_file_loading() {
        let ar = ElfArchive::open(TEST_FILE).unwrap();
        assert!(ar.root.is_none());
        let file = ar.files.get(OsStr::new(SMOLSPITE_NAME)).unwrap();
        assert_eq!(file.sh_type, SHT_AR_FILE);
    }

    #[test]
    fn file_fetch_simple() {
        let mut ar = ElfArchive::open(TEST_FILE).unwrap();
        let file = ar.get_file(OsStr::new(SMOLSPITE_NAME)).unwrap();

        let smolspite = fs::read("tests/resc/smolspite.ppm").unwrap();
        assert_eq!(file.data, smolspite);
    }

    #[test]
    fn file_info() {
        let mut ar = ElfArchive::open(TEST_FILE).unwrap();
        let file = ar.get_file(OsStr::new(SMOLSPITE_NAME)).unwrap();
        assert_eq!(file.owner(), (0x1000,0x1001));
        let data = file.data();
        let smol = File::open("tests/resc/smolspite.ppm").unwrap();
        assert_eq!(data.len() as u64, smol.metadata().unwrap().len());
    }
}

pub mod abi {
    use elf::abi::SHT_LOUSER;
    type ElfSht = u32;
    /// Indicates that the section contains an archive file.
    pub const SHT_AR_FILE: ElfSht = SHT_LOUSER;

    /// Indicates that the section contains a directory.
    /// A directory must have it's `s_entsize` field set to `8` or `4`.
    /// The section may contain an array of section numbers indicating all the sections contained in this file.
    /// When present the first entry must contain this sections number,
    /// and the second entry must contain the parent directories section number.
    pub const SHT_AR_DIR: ElfSht = SHT_AR_FILE + 1;

    /// Indicates that the section is a root directory.
    /// Semantics are identical to [SHT_AR_DIR].
    /// This type is not required, but indicates the root directory of the archive when it is.
    ///
    /// Note: This section should either have the name "/", "." or preferably ""
    /// The filename will be overridden to "/" internally.
    pub const SHT_AR_ROOT: ElfSht = SHT_AR_FILE + 2;

    /// This is the highest `SHT_*` we use.
    pub const SHT_AR_LAST: ElfSht = SHT_AR_FILE + 2;
}