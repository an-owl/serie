use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A builder for modify operations
pub struct Builder {
    entries: Vec<BuilderEntry>,

    /// `set_owner` requires the file to be "reloc". This indicates that the file must be reloc.
    /// When this is set and the file is not "reloc" then it should be set and unset after all
    /// operations are complete.
    requires_dyn: bool,

    error: Option<Error>,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Builder {
    pub const fn new() -> Builder {
        Self {
            entries: Vec::new(),
            requires_dyn: false,
            error: None,
        }
    }

    /// Add or modify existing file within the archive.
    ///
    /// `input_file` contains the file that will be written into `dts_file_name`. This will
    /// automatically chown the files to their current owner.
    pub fn add_file(&mut self, input_file: &Path, dts_file_name: &str) -> &mut Self {
        use std::os::unix::fs::MetadataExt;
        self.entries.push(BuilderEntry {
            file: String::from(dts_file_name),
            operation: BuilderOperation::Add {
                path: PathBuf::from(input_file),
            }
        });

        match std::fs::File::open(input_file) {
            Ok(f) => match f.metadata() {
                Ok(metadata) => {
                    self.set_owner_inner(dts_file_name, Some(metadata.uid()), Some(metadata.gid()), false);
                }
                Err(e) => self.set_err(Error::FailedToGetFile(e,input_file.to_path_buf()))
            }
            Err(e) => self.set_err(Error::FailedToGetFile(e,input_file.to_path_buf())),
        }

        self
    }

    /// Updates the owner of the file. If no ID is given then it will not be changed.
    pub fn set_owner(&mut self, dts_file_name: &str, uid: Option<libc::uid_t>, gid: Option<libc::gid_t>) -> &mut Self {
        self.set_owner_inner(dts_file_name,uid,gid, true);
        self
    }

    fn set_owner_inner(&mut self, dts_file_name: &str, uid: Option<libc::uid_t>, gid: Option<libc::gid_t>, check: bool) {
        self.requires_dyn = true;
        self.entries.push(BuilderEntry {
            file: String::from(dts_file_name),
            operation: BuilderOperation::Chown {check, user: uid, group: gid},
        });
    }

    pub fn remove_file(&mut self, dts_file_name: &str) -> &mut Self {
        self.entries.push(BuilderEntry {
            file: String::from(dts_file_name),
            operation: BuilderOperation::Remove,
        });

        self
    }

    fn set_err(&mut self, err: Error) {
        if self.error.is_none() {
            self.error = Some(err);
        }
    }

    pub const fn requires_dyn(&self) -> bool {
        self.requires_dyn
    }

    pub fn run(self, objcopy: &str, archive: &mut super::ElfArchive) -> Result<(), Error> {
        use std::os::unix::fs::FileTypeExt;
        if let Some(e) = self.error {
            return Err(e);
        }
        for entry in self.entries {

            match entry.operation {

                BuilderOperation::Add { path } => {
                    let file = match std::fs::File::open(&path) {
                        Ok(f) => f,
                        Err(e) => return Err(Error::FailedToGetFile(e,archive.path.clone()))
                    };
                    let meta = match file.metadata() {
                        Ok(meta) => meta,
                        Err(e) => return  Err(Error::FailedToGetFile(e, archive.path.clone())),
                    };
                    let ty = meta.file_type();

                    if ty.is_symlink() | ty.is_fifo() | ty.is_socket() | ty.is_block_device() | ty.is_char_device() {
                        return Err(Error::FileTypeError(path))
                    }

                    let mut command = Command::new(objcopy);
                    if ty.is_file() {
                        command.arg("--add-section").arg(format!("{}={}", entry.file,path.display()));
                        command.arg("--set-section-type").arg(format!("{}={}", entry.file,super::abi::SHT_AR_FILE));

                    } else if ty.is_dir() {
                        let dir_file = Self::dir_file()?;
                        command.arg("--add-section").arg(format!("{}={}", entry.file, dir_file.display()));
                        command.arg("--set-section-type").arg(format!("{}={}", entry.file, super::abi::SHT_AR_DIR));
                    } else {
                        panic!("What whe hell is {}? It's not a file or a dir!", path.display());
                    };

                    command.arg(&archive.path).spawn().map_err(Error::FailedToStartChild)?.wait().map_err(Error::ChildError)?;
                }

                BuilderOperation::Chown { check, user, group } => {
                    let (uid,gid) = if check {


                        let Some(file) = archive.get_file(
                            OsStr::new(&entry.file)
                             // shouldn't panic, we push a null byte
                        ) else { return Err(Error::FileNotInArchive(entry.file)) };

                        let (old_uid, old_gid) = file.owner();
                        (user.unwrap_or(old_uid) ,group.unwrap_or(old_gid))

                    } else {
                        (user.unwrap(), group.unwrap())
                    };


                    let mut command = Command::new(objcopy);
                    command.arg("--adjust-section-vma").arg(format!("{}=0x{gid:08x}{uid:08x}", entry.file));
                    command.arg(&archive.path).spawn().map_err(Error::FailedToStartChild)?.wait().map_err(Error::ChildError)?;
                    command.spawn().map_err(Error::FailedToStartChild)?.wait().map_err(Error::ChildError)?;
                }

                BuilderOperation::Remove => {
                    let mut command = Command::new(objcopy);

                    command.arg("--remove-section").arg(entry.file);
                    command.arg(&archive.path).spawn().map_err(Error::FailedToStartChild)?.wait().map_err(Error::ChildError)?;
                }
            }
        }
        Ok(())
    }

    fn dir_file() -> Result<PathBuf,Error> {
        let path = PathBuf::from(format!("/tmp/{}_empty", env!("CARGO_CRATE_NAME")));

        if path.is_file() {
            std::fs::File::create(&path).map_err(|_| Error::FailedToCreateDirFile)?;
            Ok(path)
        } else {
            std::fs::remove_file(&path).map_err(|_| Error::FailedToCreateDirFile)?;
            std::fs::File::create(&path).map_err(|_| Error::FailedToCreateDirFile)?;
            Ok(path)
        }
    }
}

struct BuilderEntry {
    file: String,
    operation: BuilderOperation
}

enum BuilderOperation {
    /// Add a file to the archive.
    Add{
        /// Contains the path to the file that will be added into the archive.
        path: PathBuf,
    },

    /// Set file owner/group.
    ///
    /// Note: Groups are not supported on elf32
    Chown {
        /// Indicates whether we must check that the file is actually within the archive.
        ///
        /// If `false` then both user and group must be set.
        check: bool,
        user: Option<libc::uid_t>,
        group: Option<libc::gid_t>,
    },

    /// Remove the file from the archive.
    Remove,
}

#[derive(Debug)]
pub enum Error {
    FailedToGetFile(std::io::Error, PathBuf),
    FileTypeError(PathBuf),

    /// Objcopy cannot create nobits sections, so se need to create a progbits section with an empty file.
    /// This error is thrown when we fail to create this empty file.
    FailedToCreateDirFile,

    FileNotInArchive(String),
    FailedToStartChild(std::io::Error),
    ChildError(std::io::Error),
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    use super::*;


    const SMOLSPITE_NAME: &str = "smolspite.ppm";


    #[test]
    fn check_builder() {
        let test_file = "/tmp/bash";
        let mut ss_file = File::open("tests/resc/smolspite.ppm").unwrap();
        let mut ss_buff = Vec::new();
        ss_file.read_to_end(ss_buff.as_mut()).unwrap();
        std::fs::copy("/bin/bash",test_file).unwrap();

        let elf: elf::ElfStream<elf::endian::NativeEndian,_> = elf::ElfStream::open_stream(File::open(&test_file).unwrap()).unwrap();

        let elf_ty_restore = match elf.ehdr.e_type {
            elf::abi::ET_DYN => "dyn",
            elf::abi::ET_EXEC => "exec",
            elf::abi::ET_REL => "rel",
            elf::abi::ET_NONE  => "none",
            _ => panic!("Bad elf type!")
        };
        drop(elf);

        let mut elfedit = Command::new("elfedit");
        elfedit.arg("--output-type=rel").arg(test_file).spawn().unwrap().wait().unwrap();

        let mut ar = crate::ElfArchive::open(test_file).unwrap();
        let mut builder = Builder::new();
        builder.add_file(Path::new("tests/resc/smolspite.ppm"),"smolspite.ppm");

        builder.run("llvm-objcopy", &mut ar).unwrap();

        let mut ar = crate::ElfArchive::open(test_file).unwrap();
        let ss = ar.get_file(OsStr::new(SMOLSPITE_NAME)).unwrap();
        assert_eq!(ss.data(), ss_buff);
        let meta = ss_file.metadata().unwrap();
        assert_eq!(ss.owner(), (meta.uid(), meta.gid()));


        let mut builder = Builder::new();
        builder.set_owner("smolspite.ppm", Some(0), Some(0));
        builder.run("llvm-objcopy", &mut ar).unwrap();

        let mut ar = crate::ElfArchive::open(test_file).unwrap();
        let ss = ar.get_file(OsStr::new(SMOLSPITE_NAME)).unwrap();
        assert_eq!(ss.data(), ss_buff);
        assert_eq!(ss.owner(), (0, 0));


        let mut builder = Builder::new();
        builder.remove_file("smolspite.ppm");
        builder.run("llvm-objcopy", &mut ar).unwrap();

        let mut ar = crate::ElfArchive::open(test_file).unwrap();
        assert!(ar.get_file(OsStr::new(SMOLSPITE_NAME)).is_none());


        let mut elfedit = std::process::Command::new("elfedit");
        elfedit.arg("--output-type").arg(elf_ty_restore).arg(test_file).spawn().unwrap().wait().unwrap();
    }
}