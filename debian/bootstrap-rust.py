import hashlib
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

VERSION = "1.100.1"
DIST = "https://static.rust-lang.org/dist"
MANIFEST_SHA256 = "5b7037aed7436905b9c8ebc5af92554df9e045408a294a8f08f216ff7687d273"


def download(url, path, expected_sha256):
    subprocess.run(["curl", "--proto", "=https", "-fsSL", "-o", path, url], check=True)
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != expected_sha256:
            sys.exit(f"Rust download checksum mismatch: {url}")


def main(prefix):
    arch = subprocess.check_output(["dpkg-architecture", "-qDEB_BUILD_ARCH"], text=True).strip()
    target = {
        "amd64": "x86_64-unknown-linux-gnu",
        "arm64": "aarch64-unknown-linux-gnu",
        "loong64": "loongarch64-unknown-linux-gnu",
        "riscv64": "riscv64gc-unknown-linux-gnu",
        "s390x": "s390x-unknown-linux-gnu",
        "i386": "i686-unknown-linux-gnu",
        "armhf": "armv7-unknown-linux-gnueabihf",
        "armel": "arm-unknown-linux-gnueabi",
    }.get(arch)
    if target is None:
        sys.exit(f"No official Rust {VERSION} toolchain configured for Debian architecture {arch}")

    print(f"Preparing Rust {VERSION} ({target}) for Sonde", flush=True)
    with tempfile.TemporaryDirectory(prefix="sonde-rust-") as tmp:
        path = Path(tmp) / "manifest.toml"
        download(f"{DIST}/channel-rust-{VERSION}.toml", path, MANIFEST_SHA256)
        with path.open("rb") as stream:
            packages = tomllib.load(stream)["pkg"]
        for component in ("rustc", "rust-std", "cargo"):
            release = packages[component]["target"][target]
            url = release["xz_url"]
            archive = Path(tmp) / url.rsplit("/", 1)[-1]
            download(url, archive, release["xz_hash"])
            subprocess.run(["tar", "-xJf", archive, "-C", tmp], check=True)
            installer = archive.name.removesuffix(".tar.xz") + "/install.sh"
            subprocess.run(["sh", installer, f"--prefix={prefix}", "--disable-ldconfig"], cwd=tmp, check=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
