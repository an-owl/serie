# Serie

**An elf based file archiver.** 

## What?

Serie is a file archiver using the Executable-Linkable-Format

## Install

```
cargo install --git https://github.com/an-owl/serie.git
```

## Features

* Add/extract files form ELFs.
* Can store UID.
  * Can also store GID on ELF32's,
* ~~Compression~~ Nope.
* Can store filenames?
  * Well... it should.
* Compatible with existing executables. Using executables as an archive should not affect executables/libraries.

## Why should I use this?

IDK, maybe you're dumb.

I made this because I thought it would be funny.

## How?

Siere operates by inserting sections into an ELF file using user defined section types.
These can be relatively easily inserted and removed without recompiling anything.

### Limitations

* Currently, Siere relies on both llvm-binutils & GNU binutils, because neither can entirely do what Serie needs.
* \*binutils sanity checks also attempts to fight Sierie with several operations, making the backend quite frustrating to program
(Apparently tying to use an executable as a filesystem is not considered "sane").
* While ELF files support zstd compression I really just didn't want to get back in the ring for another round with objcopy. 
