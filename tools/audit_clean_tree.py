#!/usr/bin/env python3
"""Pre-release IP, binary, and privacy audit for the public repository.

Fails with exit code 1 if any game binary/data file, compiled artifact, private
host path, internal infrastructure name, private LAN IP, or key material is found
in the tracked tree.
"""
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent

FORBIDDEN_EXTS = {
    ".exe", ".dll", ".so", ".apk", ".idsig", ".o", ".a", ".forge", ".bik",
    ".bin", ".dat", ".dds", ".wav", ".dxvk-cache", ".log",
    ".keystore", ".jks", ".pem", ".key", ".pk8",
    ".jpg", ".jpeg", ".png", ".webp", ".bmp",
}

FORBIDDEN_PATTERNS = [
    (re.compile(r"/mnt/cache|/mnt/user|/srv/plum|/home/node"), "internal mount path"),
    (re.compile(r"plum-hub|geekom|android-app-creator|wind-waker-android|se64-odin|com\.plum\.se64|bbb64198", re.I), "internal infrastructure name"),
    (re.compile(r"192\.168\.\d+\.\d+|10\.10\.10\."), "private LAN IP"),
    (re.compile(r"-----BEGIN (RSA |EC |OPENSSH )?PRIVATE KEY-----"), "private key material"),
    (re.compile(r"TrackmaniaTurbo|ManiaPlanet|libtmturbo", re.I), "stale template reference"),
]

SKIP_DIRS = {".git", "ref", "gen", "work", "out", "third_party", ".venv", "__pycache__", ".gradle", "jniLibs", "patched"}

SELF_REL = Path("tools/audit_clean_tree.py")

ALLOWED_IMAGE_PATTERNS = (
    re.compile(r"^docs/images/[a-z0-9-]+\.jpg$"),
)


def main() -> int:
    errors = []
    file_count = 0
    for p in sorted(REPO.rglob("*")):
        if not p.is_file():
            continue
        rel = p.relative_to(REPO)
        if any(part in SKIP_DIRS for part in rel.parts):
            continue
        if len(rel.parts) >= 2 and rel.parts[0] == "android" and ("build" in rel.parts[1:3]):
            continue
        file_count += 1
        s = rel.as_posix()
        if any(pat.match(s) for pat in ALLOWED_IMAGE_PATTERNS):
            continue
        if p.suffix.lower() in FORBIDDEN_EXTS:
            errors.append(f"FORBIDDEN_EXT: {rel}")
            continue
        if rel == SELF_REL or s.endswith(".jar") or s.endswith(".xz"):
            continue
        try:
            text = p.read_text(encoding="utf-8", errors="ignore")
        except OSError as exc:
            errors.append(f"READ_ERR: {rel}: {exc}")
            continue
        for pat, label in FORBIDDEN_PATTERNS:
            m = pat.search(text)
            if m:
                errors.append(f"FORBIDDEN_{label.upper().replace(' ', '_')}: {rel} ({m.group(0)!r})")

    if errors:
        print(f"AUDIT FAILED ({len(errors)} findings across {file_count} files):", file=sys.stderr)
        for e in errors[:100]:
            print("  -", e, file=sys.stderr)
        return 1

    print(f"AUDIT PASS: {file_count} files verified clean "
          "(0 game files/binaries, 0 private paths/IPs/keys, 0 stale template refs)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
