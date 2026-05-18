use elf::endian::AnyEndian;
use elf::section::SectionHeader;
use elf::ElfStream;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs::File;
use std::path::Path;


pub struct ElfArchive {
    file: ElfStream<AnyEndian, File>,
    /// Indicates the archive root directory
    root: Option<usize>,
    files: BTreeMap<CString, SectionHeader>,
}

impl<'a> ElfArchive {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let f = File::open(path).map_err(|e| Error::FailedToOpen(e))?;
        let mut elf: ElfStream<AnyEndian,_> = ElfStream::open_stream(f).map_err(|e| Error::FailedToRead(e))?;

        let strings_header = elf.section_headers()[elf.ehdr.e_shstrndx as usize];

        let (strings, None) = elf.section_data(&strings_header).map_err(|e| Error::NoStrings(e))? else {
            panic!("No compression support yet")
        };
        let strings = Vec::from(strings);
        let mut files = BTreeMap::new();
        let mut root = None;

        for (sh_num, section) in elf.section_headers().iter().enumerate().filter(|(_,sh)| {
            // Filter out all unimportant sections.
            match sh.sh_type {
                abi::SHT_AR_FILE..abi::SHT_AR_LAST => true,
                _ => false,
            }
        }) {

            let string = match section.sh_type {
                abi::SHT_AR_ROOT => {
                    root = Some(sh_num);
                    CString::new(b"/\0").unwrap()
                },
                _ => {
                    let Some(str_raw) = strings.get(section.sh_name as usize..).and_then(|e| core::ffi::CStr::from_bytes_until_nul(e).ok()) else {
                        eprintln!("Failed to get section name string");
                        return Err(Error::FileMalformed(None))
                    };
                    CString::from(str_raw)
                }
            };

            files.insert(string, *section);
        }

        Ok(
            ElfArchive {
                file: elf,
                root,
                files,
            }
        )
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
    use std::ffi::CString;

    #[test]
    fn test_file_loading() {
        let ar = ElfArchive::open("tests/resc/sandbox").unwrap();
        assert!(ar.root.is_none());
        let file = ar.files.get(&CString::new(b"smolspite.ppm").unwrap()).unwrap();
        assert_eq!(file.sh_type, SHT_AR_FILE);
    }
}

mod abi {
    use elf::abi::SHT_LOUSER;
    type ElfSht = u32;
    /// Indicates that the section contains an archive file.
    pub(super) const SHT_AR_FILE: ElfSht = SHT_LOUSER;

    /// Indicates that the section contains a directory.
    /// A directory must have it's `s_entsize` field set to `8` or `4`.
    /// The section may contain an array of section numbers indicating all the sections contained in this file.
    /// When present the first entry must contain this sections number,
    /// and the second entry must contain the parent directories section number.
    pub(super) const SHT_AR_DIR: ElfSht = SHT_AR_FILE + 1;

    /// Indicates that the section is a root directory.
    /// Semantics are identical to [SHT_AR_DIR].
    /// This type is not required, but indicates the root directory of the archive when it is.
    ///
    /// Note: This section should either have the name "/", "." or preferably ""
    /// The filename will be overridden to "/" internally.
    pub(super) const SHT_AR_ROOT: ElfSht = SHT_AR_FILE + 2;

    /// This is the highest `SHT_*` we use.
    pub(super) const SHT_AR_LAST: ElfSht = SHT_AR_FILE + 2;
}