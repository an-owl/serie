use clap::{Parser, Subcommand};
use elf_ar::ElfArchive;
use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

fn main() {
    let opts = Options::parse();

    let mut ar = match ElfArchive::open(&opts.input_file) {
        Ok(archive) => archive,
        Err(e) => {
            eprintln!("Failed to open archive {}: {e:?}", opts.input_file);
            std::process::exit(1);
        },
    };

    opts.operate(&mut ar);


}

#[derive(Parser, Debug)]
struct Options {
    #[clap(subcommand)]
    mode: Operation,
    input_file: String,
    #[clap(short, long)]
    recursive: bool,
}

impl Options {
    fn objcopy(&self) -> Option<PathBuf> {
        let tools = llvm_tools::LlvmTools::new().inspect_err(|e| eprintln!("Failed to get objcopy: {e:?}")).ok()?;
        tools.tool("llvm-objcopy")

    }

    fn elfedit(&self) -> Option<PathBuf> {
        let t = std::env::var("PATH").unwrap_or(String::from("/bin"));
        for i in t.split(':') {
            let elfedit = Path::new(i).with_file_name("elfedit");
            if elfedit.exists() {
                return Some(elfedit);
            }
        }
        None
    }

    fn operate(&self, ar: &mut ElfArchive) {
        match &self.mode {
            Operation::Add { files } => self.add(ar, files),
            Operation::Remove { files } => self.remove(ar, files),
            Operation::Extract { files, output } => self.extract(ar,output.clone(),files),
            Operation::Modify { files } => self.modify(ar, files),
            Operation::List { files } => self.list(ar, files),
        }
    }

    fn add(&self, ar: &mut ElfArchive, files: &[PathBuf]) {
        let _restore = RestoreElfType::new(ar,self);
        let mut builder = elf_ar::write::Builder::new();
        for file in files.iter().filter(|p| !p.as_os_str().is_empty()) {
            builder.add_file(file,&file.display().to_string());
        }

        let Some(objcopy) = self.objcopy() else {
            eprintln!("Failed to locate objcopy");
            std::process::exit(libc::ENOENT);
        };
        builder.run(objcopy.to_str().unwrap(), ar).unwrap();
    }

    fn remove(&self, ar: &mut ElfArchive, files: &[String]) {
        let mut builder = elf_ar::write::Builder::new();
        for file in files.iter().filter(|s| !s.is_empty()) {
            builder.remove_file(file);
        }

        let Some(objcopy) = self.objcopy() else {
            eprintln!("Failed to locate objcopy");
            std::process::exit(libc::ENOENT);
        };
        builder.run(objcopy.to_str().unwrap(), ar).unwrap();
    }

    fn extract(&self, ar: &mut ElfArchive, output: PathBuf, files: &[String]) {
        for tgt in files.iter().filter(|s| !s.is_empty() ) {
            let mut file = output.clone();
            file.push(tgt);

            // We must always have a path segment here
            // because we always push the file onto an existing path
            let parent = file.parent().unwrap();
            if !parent.exists() {
                match std::fs::create_dir_all(parent) {
                    Ok(_) => (),
                    Err(e) => {
                        eprintln!("Failed to create directory {}: {e}", tgt);
                        std::process::exit(e.raw_os_error().unwrap_or(libc::EINVAL));
                    }
                }
            }

            let af = match ar.get_file(std::ffi::OsStr::new(tgt)) {
                Some(af) => af,
                None => {
                    eprintln!("{tgt}: Not found, skipping");
                    continue
                }
            };

            match af.header().sh_type {
                elf_ar::abi::SHT_AR_DIR | elf_ar::abi::SHT_AR_ROOT => {
                    let Ok(_) = std::fs::create_dir(&file).inspect_err(|e| eprintln!("Failed to create directory {}: {e}", file.display())) else {
                        continue;
                    };
                }

                elf_ar::abi::SHT_AR_FILE => {
                    let Ok(mut f) = File::create(&file).inspect_err(|e| eprintln!("Failed to create file {}: {e}", file.display())) else {
                        continue;
                    };

                    match f.write(&af.data()) {
                        Ok(bytes) => {
                            if bytes != af.data().len() {
                                eprintln!("{}: Only wrote {bytes} of {} bytes", file.display(), af.data().len());
                            }
                        },
                        Err(e) => {
                            eprintln!("Failed to write into {}: {e}", tgt);
                        }
                    }
                }
                e => eprintln!("{tgt} has unknown sh_type: {e:#x}"),
            }

            // We have created the file and its accessable, i'm not reallysure this can throw
            // an error without some horrid timing
            let f = File::open(&file).unwrap();
            match unsafe { libc::fchown(f.as_raw_fd(), af.header().file_owner, af.header().file_group) } {
                0 => {}
                e => eprintln!("Failed to set owner for {}: {e:#x}",file.display()),
            }
        }
    }

    fn modify(&self, ar: &mut ElfArchive, ops: &[String]) {
        let mod_options = ops.iter().filter_map(|st| {
            let rc = ModifyOperation::parse(st);
            if rc.is_none() {
                eprintln!("Failed to parse modify string {st}, skipping");
            };
            rc
        });

        for m in mod_options {
            if let Err(()) = m.update(self, ar) {
                eprintln!("Failed to fully update file {}",m.file.display());
            }
        }
    }

    fn list(&self, ar: &mut ElfArchive, files: &[String]) {
        use std::os::unix::ffi::OsStrExt;
        for file in files {
            for listed in ar.list().filter(|name| name.as_bytes().starts_with(file.as_bytes()) ) {
                // unwrap: IDK what kind of errors this will reasonably throw out
                std::io::stdout().write_all(listed.as_bytes()).unwrap();
                std::io::stdout().write_all(b"\n").unwrap();
            }
        }
    }
}


#[derive(Subcommand, Debug, Clone)]
enum Operation {
    Add {
        files: Vec<PathBuf>,
    },
    #[command(alias = "rm", after_long_help = "Removes selected files from the archive")]
    Remove {
        files: Vec<String>,
    },
    #[command(name = "ex", after_long_help = "Extract selected files into the location selected by --output (default: `.`)")]
    Extract {
        #[clap(short, long, default_value = ".")]
        output: PathBuf,
        files: Vec<String>,
    },
    #[command(name = "mod")]
    Modify {
        files: Vec<String>,
    },
    #[command(name = "ls")]
    #[command(after_long_help = "Lists all files in the selected directories\nNote: may output duplicate entries when more than one path is given")]
    List {
        #[clap(default_value = "")]
        files: Vec<String>,
    },
}

struct ModifyOperation {
    file: OsString,
    new_uid: Option<libc::uid_t>,
    new_gid: Option<libc::gid_t>,
}

impl ModifyOperation {
    fn parse(input: &str) -> Option<ModifyOperation> {
        let Some((fname,ops)) = input.find(':').map(|i| input.split_at(i)) else {
            Self::error(':');
            return None
        };
        // Removes leading ":"
        let ops = ops.split_at(1).1;

        let mut this = Self {
            file: OsString::from_str(fname).unwrap(),
            new_uid: None,
            new_gid: None,
        };

        for i in ops.split(',').filter(|e| !e.is_empty()) {
            let Some((prop,value)) = i.find('=').map(|n| i.split_at(n) ) else {
                Self::error('=');
                return None;
            };
            this.set_property(prop, value).ok()?;
        };

        Some(this)
    }

    fn set_property(&mut self, property: &str, value: &str) -> Result<(),()> {
        // Removes the leading '='
        let value = value.split_at(1).1;
        fn parse_int(num: &str) -> Option<u32> {
            let radx = match num {
                r if r.starts_with("0x") | r.starts_with("0X") => 16,
                r if r.starts_with("0b") | r.starts_with("0B") => 2,
                r if r.starts_with("0o") | r.starts_with("0O") => 8,
                _ => 10
            };
            u32::from_str_radix(num, radx).ok()
        }

        macro_rules! set_properties {
            ($($name:literal => $parse:expr),*) => {
                match property {
                    $($name => {$parse})*
                    _ => {
                        eprintln!("Unknown property '{}'", property);
                        eprint!("Expected one of");
                        $(
                            eprint!($name);
                        )*
                        eprintln!();
                    }
                }
            };
        }

        set_properties! {
            "gid" => {
                let e @ Some(_) = parse_int(value) else {
                    eprintln!("Invalid value for `gid`: expected an integer got {value}");
                    return Err(());
                };
                self.new_gid = e;

            },
            "uid" => {
                let e @ Some(_) = parse_int(value) else {
                    eprintln!("Invalid value for `uid`: expected an integer got {value}");
                    return Err(());
                };
                self.new_uid = e;
            },
            "owner" => {
                let (owner,group) = match value.find(':').map(|i| value.split_at(i) ) {
                    Some(v) => v,
                    None => (value,""),
                };
                let group = group.split_at(1).1;

                let e @ Some(_) = parse_int(owner) else {
                    eprintln!("Invalid value for `uid`: expected an integer got {value}");
                    return Err(());
                };
                self.new_uid = e;

                if !group.is_empty() {
                    let e @ Some(_) = parse_int(group) else {
                        eprintln!("Invalid value for `gid`: expected an integer got {value}");
                        return Err(());
                    };
                    self.new_gid = e;
                }
            }
        }
        Ok(())
    }

    fn update(&self, opts: &Options, archive: &mut ElfArchive) -> Result<(), ()> {
        let mut builder = elf_ar::write::Builder::new();
        if self.new_uid.is_some() | self.new_gid.is_some() {
            builder.set_owner(
                &String::from_utf8_lossy(self.file.as_bytes()),
                self.new_uid,
                self.new_gid,
            );
        }

        // Will restore e_type on drop
        let _restore = if builder.requires_dyn() {
            Some(RestoreElfType::new(archive,opts)?)
        } else {
            None
        };

        builder.run(opts.objcopy().ok_or(())?.to_str().unwrap(), archive).map_err(|e| {
            eprintln!("Failed to update file {e:?}");
        })?;
        Ok(())
    }

    fn error(expected: char) {
        eprintln!("Invalid modification format");
        eprintln!("expected token '{}' was not found", expected);
        eprintln!("Help: expected format `/path/to/file:property1=value1,property2=value2`");
    }
}

struct RestoreElfType {
    name: PathBuf,
    typ: &'static str,
    elf_edit: PathBuf,
}

impl RestoreElfType {
    fn new(ar: &ElfArchive, opts: &Options) -> Result<RestoreElfType, ()> {
        let typ = match ar.ehdr.e_type {
            elf::abi::ET_NONE => "none",
            elf::abi::ET_REL => "rel",
            elf::abi::ET_DYN => "dyn",
            elf::abi::ET_EXEC => "exec",
            e => {
                eprintln!("Unable to resolve elf type {e}");
                return Err(());
            }
        };
        let elfedit = opts.elfedit().ok_or(())?;
        let mut cmd = std::process::Command::new(&elfedit);
        cmd.arg("--output-type").arg("rel").arg(ar.filename());
        cmd.spawn().map_err(|e| {
            eprintln!("Failed to start elfedit: {e}");
        })?
            .wait()
            .map_err(|e| {
                eprintln!("Failed to run elfedit: {e}");
            })?;

        Ok(
            Self {
                name: ar.filename().to_path_buf(),
                typ,
                elf_edit: elfedit
            }
        )
    }
}

impl Drop for RestoreElfType {
    fn drop(&mut self) {
        let mut cmd = std::process::Command::new(&self.elf_edit);
        cmd.arg("--output-type").arg(self.typ).arg(&self.name);
        let _ = cmd.spawn().map_err(|e| {
            eprintln!("Failed to restore {}: {e}", self.name.display());
        }).map(|mut c| c.wait().map_err(|e| {
            eprintln!("Failed to run elfedit: {e}");
        } ));
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io::Read;
    use crate::{ModifyOperation, Options};
    use clap::Parser;
    use std::path::Path;
    use elf_ar::ElfArchive;

    #[test]
    fn parse_add() {
        let opts = Options::try_parse_from(["", "-r", "foo", "add", "bar", "baz"]).unwrap();
        if !matches!(opts, Options {
            recursive: true,
            mode: super::Operation::Add {..},
            ..
        }) {
            panic!();
        }
        assert_eq!(opts.input_file, "foo");
        let super::Operation::Add { files } = opts.mode else {unreachable!()};

        for (l, r) in files.iter().zip(["bar", "baz"].iter()) {
            assert_eq!(l, Path::new(r));
        }
    }

    #[test]
    fn parse_extract() {
        let opts = Options::try_parse_from(["", "foo", "ex", "bar", "baz", "-o","outfile"]).unwrap();
        assert!(!opts.recursive);
        let super::Operation::Extract { files, output: out} = opts.mode else {unreachable!()};

        assert_eq!(out, Path::new("outfile"));

        for (l, r) in files.iter().zip(["bar", "baz"].iter()) {
            assert_eq!(l, Path::new(r));
        }
    }

    #[test]
    #[ignore]
    /// This is so can get the help text while debugging
    fn help() {
        let err = Options::try_parse_from(["","--help"]).unwrap_err();
        eprintln!("{}", err);
    }

    #[test]
    fn test_modify_parse() {
        for i in ["file:uid=0,gid=0","file:owner=0:0"] {
            let modify = ModifyOperation::parse(i).unwrap();

            assert_eq!(modify.file, "file");
            assert_eq!(modify.new_gid, Some(0));
            assert_eq!(modify.new_gid, Some(0));
        }

        let op = ModifyOperation::parse("file:").unwrap();
        assert_eq!(op.file, "file");
        assert_eq!(op.new_uid, None);
        assert_eq!(op.new_gid, None);
    }

    #[test]
    fn test_add() {
        let archive_name = "add.elf";
        std::fs::copy("/bin/bash", archive_name).unwrap();

        let opts = Options::try_parse_from(["", "add.elf", "add", "Cargo.toml","target","Cargo.lock"]).unwrap();
        let mut archive = ElfArchive::open(archive_name).unwrap();
        opts.operate(&mut archive);

        let mut found = 0;

        let mut archive = ElfArchive::open(archive_name).unwrap();
        for i in archive.list().cloned().collect::<Vec<_>>() {
            let t = archive.get_file(&i).unwrap();

            match i.to_str().unwrap() {
                "target" => {
                    assert_eq!(t.header().sh_type, elf_ar::abi::SHT_AR_DIR);
                    found |= 1;
                }
                "Cargo.lock" => {
                    assert_eq!(t.header().sh_type, elf_ar::abi::SHT_AR_FILE);
                    found |= 1 << 1;
                }
                "Cargo.toml" => {
                    assert_eq!(t.header().sh_type, elf_ar::abi::SHT_AR_FILE);
                    found |= 1 << 2;
                }
                _ => panic!("unexpected file"),
            }
        }
        std::fs::remove_file(archive_name).unwrap();
        assert_eq!(found, 7);
    }

    #[test]
    fn test_extract() {
        let archive_name = "extract.elf";
        std::fs::copy("/bin/bash", archive_name).unwrap();
        let opts = Options::try_parse_from(["", archive_name, "add", "Cargo.toml","target","Cargo.lock"]).unwrap();
        let mut archive = ElfArchive::open(archive_name).unwrap();
        opts.operate(&mut archive);

        let output_dir = "extract.d";
        let opts = Options::try_parse_from(["", archive_name, "ex", "Cargo.toml","target","Cargo.lock", "--output", output_dir]).unwrap();
        let mut archive = ElfArchive::open(archive_name).unwrap();
        opts.operate(&mut archive);

        let mut new = File::open(output_dir.to_string()+"/Cargo.toml").unwrap();
        let mut new_buff = Vec::new();
        new.read_to_end(&mut new_buff).unwrap();
        let mut old = File::open("Cargo.toml").unwrap();
        let mut old_buff = Vec::new();
        old.read_to_end(&mut old_buff).unwrap();
        assert_eq!(new_buff, old_buff);

        let mut new = File::open(output_dir.to_string()+"/Cargo.lock").unwrap();
        let mut new_buff = Vec::new();
        new.read_to_end(&mut new_buff).unwrap();
        let mut old = File::open("Cargo.lock").unwrap();
        let mut old_buff = Vec::new();
        old.read_to_end(&mut old_buff).unwrap();
        assert_eq!(new_buff, old_buff);

        let tgt = File::open(output_dir.to_string()+"/target").unwrap();
        assert!(tgt.metadata().unwrap().is_dir());

        std::fs::remove_dir_all(output_dir).unwrap();
        std::fs::remove_file(archive_name).unwrap();
    }

    #[test]
    fn test_modify() {
        let archive_name = "modify.elf";
        std::fs::copy("/bin/bash", archive_name).unwrap();
        let opts = Options::try_parse_from(["",archive_name, "add", "Cargo.toml","target","Cargo.lock"]).unwrap();
        let mut archive = ElfArchive::open(archive_name).unwrap();
        opts.operate(&mut archive);

        let opts = Options::try_parse_from(["",archive_name,"mod", "Cargo.toml:owner=0:0","Cargo.lock:gid=0","target:uid=0"]).unwrap();
        let mut archive = ElfArchive::open(archive_name).unwrap();
        opts.operate(&mut archive);

        let mut archive = ElfArchive::open(archive_name).unwrap();
        let file = archive.get_file(OsStr::new("Cargo.toml")).unwrap();
        assert_eq!(file.header().file_owner,0);
        assert_eq!(file.header().file_group,0);

        let file = archive.get_file(OsStr::new("Cargo.lock")).unwrap();
        assert_eq!(file.header().file_group,0);

        let file = archive.get_file(OsStr::new("target")).unwrap();
        assert_eq!(file.header().file_owner,0);

        std::fs::remove_file(archive_name).unwrap();
    }

    #[test]
    fn test_remove() {
        let archive_name = "remove.elf";
        std::fs::copy("/bin/bash", archive_name).unwrap();
        let opts = Options::try_parse_from(["",archive_name, "add", "Cargo.toml","target","Cargo.lock"]).unwrap();
        let mut archive = ElfArchive::open(archive_name).unwrap();
        opts.operate(&mut archive);

        let opts = Options::try_parse_from(["",archive_name,"remove", "Cargo.toml"]).unwrap();
        let mut archive = ElfArchive::open(archive_name).unwrap();
        opts.operate(&mut archive);

        let mut archive = ElfArchive::open(archive_name).unwrap();
        let None = archive.get_file(OsStr::new("Cargo.toml")) else {
            panic!()
        };
        archive.get_file(OsStr::new("Cargo.lock")).unwrap();
        archive.get_file(OsStr::new("target")).unwrap();

        let opts = Options::try_parse_from(["",archive_name,"remove", "Cargo.lock"]).unwrap();
        let mut archive = ElfArchive::open(archive_name).unwrap();
        opts.operate(&mut archive);

        let mut archive = ElfArchive::open(archive_name).unwrap();
        let None = archive.get_file(OsStr::new("Cargo.lock")) else {
            panic!()
        };
        archive.get_file(OsStr::new("target")).unwrap();
        std::fs::remove_file(archive_name).unwrap();
    }
}