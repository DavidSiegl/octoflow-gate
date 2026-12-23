//! The platforms code is built for, in Go's names, which one vocabulary gives an operating system and an architecture
//! alike; a front end maps them to its own language's.

use std::fmt;

/// The `GOOS` values, from `go tool dist list`, with the older `nacl`.
pub const GOOSES: [&str; 18] = [
    "aix",
    "android",
    "darwin",
    "dragonfly",
    "freebsd",
    "hurd",
    "illumos",
    "ios",
    "js",
    "linux",
    "nacl",
    "netbsd",
    "openbsd",
    "plan9",
    "solaris",
    "wasip1",
    "windows",
    "zos",
];

/// The `GOARCH` values go/build knows (`knownArch`).
pub const GOARCHES: [&str; 24] = [
    "386",
    "amd64",
    "amd64p32",
    "arm",
    "armbe",
    "arm64",
    "arm64be",
    "loong64",
    "mips",
    "mipsle",
    "mips64",
    "mips64le",
    "mips64p32",
    "mips64p32le",
    "ppc",
    "ppc64",
    "ppc64le",
    "riscv",
    "riscv64",
    "s390",
    "s390x",
    "sparc",
    "sparc64",
    "wasm",
];

/// One of [`GOOSES`] with one of [`GOARCHES`], whether or not a toolchain builds for the pair; shown as
/// [`Platform::named`] reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    /// Its index in [`GOOSES`].
    os: usize,
    /// Its index in [`GOARCHES`].
    arch: usize,
}

impl Platform {
    /// The platform `name` names, a `GOOS`, `/` and a `GOARCH`, as `linux/386`; None for anything else.
    pub fn named(name: &str) -> Option<Platform> {
        let (os, arch) = name.split_once('/')?;
        let index = |names: &[&str], name| names.iter().position(|&n| n == name);
        Some(Platform { os: index(&GOOSES, os)?, arch: index(&GOARCHES, arch)? })
    }

    /// The platform this program was built for, also where it runs on another by emulation; None for one Go has no
    /// name for, or whose name is not mapped here.
    pub fn here() -> Option<Platform> {
        Platform::of_target(std::env::consts::OS, std::env::consts::ARCH, cfg!(target_endian = "big"))
    }

    /// [`Platform::here`] for a program built for the `target_os` `os` and the `target_arch` `arch`.
    fn of_target(os: &str, arch: &str, big_endian: bool) -> Option<Platform> {
        let os = match os {
            "macos" => "darwin",
            os => os,
        };
        let arch = match (arch, big_endian) {
            ("x86", _) => "386",
            ("x86_64", _) => "amd64",
            ("aarch64", _) => "arm64",
            ("arm", _) => "arm",
            ("loongarch64", _) => "loong64",
            ("mips", true) => "mips",
            ("mips", false) => "mipsle",
            ("mips64", true) => "mips64",
            ("mips64", false) => "mips64le",
            ("powerpc", _) => "ppc",
            ("powerpc64", true) => "ppc64",
            ("powerpc64", false) => "ppc64le",
            ("riscv32", _) => "riscv",
            ("riscv64", _) => "riscv64",
            ("s390x", _) => "s390x",
            ("sparc", _) => "sparc",
            ("sparc64", _) => "sparc64",
            ("wasm32", _) => "wasm",
            _ => return None,
        };
        Platform::named(&format!("{os}/{arch}"))
    }

    /// Its `GOOS`, one of [`GOOSES`].
    pub fn os(self) -> &'static str {
        GOOSES[self.os]
    }

    /// Its `GOARCH`, one of [`GOARCHES`].
    pub fn arch(self) -> &'static str {
        GOARCHES[self.arch]
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}/{}", self.os(), self.arch())
    }
}

/// A set of [`Platform`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platforms {
    /// For each of [`GOOSES`], by index, the architectures it is in the set with, a bit each by index in [`GOARCHES`].
    arches: [u32; GOOSES.len()],
}

impl Platforms {
    /// Every platform `belongs` holds for.
    pub fn those(belongs: impl Fn(Platform) -> bool) -> Platforms {
        let arches_of = |os| {
            let arches = (0..GOARCHES.len()).filter(|&arch| belongs(Platform { os, arch }));
            arches.fold(0, |bits, arch| bits | 1 << arch)
        };
        Platforms { arches: std::array::from_fn(arches_of) }
    }

    /// Whether `platform` is one of them.
    pub fn contains(&self, platform: Platform) -> bool {
        self.arches[platform.os] & 1 << platform.arch != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_platform_is_named_by_a_goos_and_a_goarch_alone() {
        let platform = Platform::named("linux/386").unwrap();
        assert_eq!((platform.os(), platform.arch(), platform.to_string()), ("linux", "386", "linux/386".into()));
        for name in ["", "linux", "linux/", "/386", "386/linux", "linux/x86", "macos/arm64", "linux/386/", " linux/386"]
        {
            assert_eq!(Platform::named(name), None, "{name:?}");
        }
    }

    #[test]
    fn a_rust_target_is_the_platform_go_names_for_it() {
        for (os, arch, big_endian, name) in [
            ("macos", "aarch64", false, Some("darwin/arm64")),
            ("linux", "x86", false, Some("linux/386")),
            ("linux", "powerpc64", false, Some("linux/ppc64le")),
            ("linux", "powerpc", true, Some("linux/ppc")),
            ("linux", "riscv32", false, Some("linux/riscv")),
            ("linux", "sparc", true, Some("linux/sparc")),
            ("linux", "m68k", true, None),
        ] {
            let platform = Platform::of_target(os, arch, big_endian);
            assert_eq!(platform.map(|p| p.to_string()).as_deref(), name, "{os} {arch}");
        }
    }

    #[test]
    fn a_set_holds_the_platforms_it_was_made_of_and_no_other() {
        let set = Platforms::those(|p| p.os() == "zos" || p.arch() == "wasm");
        for (name, held) in
            [("zos/386", true), ("zos/wasm", true), ("aix/wasm", true), ("aix/386", false), ("windows/sparc64", false)]
        {
            assert_eq!(set.contains(Platform::named(name).unwrap()), held, "{name}");
        }
    }
}
