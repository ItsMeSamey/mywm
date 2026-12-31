#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exact selected Linux Rust dependency notices, one body per byte digest."""
import gzip
import hashlib
import json
import pathlib
import re
import shutil
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
PINNED = ROOT / "packaging/rust-notices"
PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")


def selected_packages(metadata):
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    roots = [p for p in metadata["workspace_members"] if packages[p]["name"] == "mywm"]
    if len(roots) != 1:
        raise RuntimeError("Expected exact mywm package")
    seen, pending = set(), roots.copy()
    while pending:
        key = pending.pop()
        if key in seen:
            continue
        seen.add(key)
        pending.extend(dep["pkg"] for dep in nodes[key]["deps"]
                       if any(kind["kind"] in (None, "build") for kind in dep["dep_kinds"]))
    # The root MIT notice covers the in-tree Qt bridge. Keep its dependencies.
    bridge = str(ROOT / "qt-menu" / "Cargo.toml")
    return sorted((packages[key] for key in seen if key not in roots
                   and packages[key]["manifest_path"] != bridge),
                  key=lambda p: (p["name"], p["version"], p["id"]))


def digest(data):
    return hashlib.sha256(data).hexdigest()


def git_blob(data):
    return hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest()


def crate_notices(source, package):
    files = {f for f in source.rglob("*")
             if f.is_file() and not f.is_symlink() and f.name.upper().startswith(PREFIXES)}
    named = package.get("license_file")
    if named:
        file = (source / named).resolve(strict=True)
        if not file.is_relative_to(source.resolve()) or not file.is_file():
            raise RuntimeError("Invalid declared license_file: " + package["name"])
        files.add(file)
    for file in sorted(files):
        if not file.resolve().is_relative_to(source.resolve()):
            raise RuntimeError("Notice outside selected crate: " + package["name"])
        yield str(file.relative_to(source)), file.read_bytes(), {"kind": "published-crate"}


def exact_upstream_notices(source, package, extras, key):
    data = extras[key]
    vcs = json.loads((source / ".cargo_vcs_info.json").read_text())["git"]["sha1"]
    if vcs != data["crate_vcs_commit"]:
        raise RuntimeError("Pinned notice source commit differs: " + key)
    for n in data["notices"]:
        file = PINNED / n["stored"]
        if file.parent != PINNED or file.is_symlink():
            raise RuntimeError("Invalid pinned notice path: " + key)
        body = file.read_bytes()
        if digest(body) != n["sha256"] or git_blob(body) != n["git_blob_sha1"]:
            raise RuntimeError("Exact upstream notice hash differs: " + key)
        origin = {"kind": "official-upstream", "crate_vcs_commit": vcs,
                  "url": data["repository"]+"/blob/"+n["source_commit"]+"/"+n["path"],
                  "git_blob_sha1": n["git_blob_sha1"]}
        if "provenance" in data:
            origin["provenance"] = data["provenance"]
        yield n["path"], body, origin
    if key == "drm-fourcc 2.2.0":
        # Never invent the missing historic MIT text: keep exact original
        # declared author and SPDX lines alongside the later official body.
        lines = (source / "Cargo.toml.orig").read_bytes().splitlines(keepends=True)
        attribution = b"".join(line for line in lines
                               if line.startswith((b"authors = ", b"license = ", b"repository = ")))
        if b'authors = ["Daniel Franklin ' not in attribution or b'license = "MIT"' not in attribution:
            raise RuntimeError("Published drm-fourcc attribution changed")
        yield "Cargo.toml.orig (author, license, repository declarations)", attribution, {
            "kind": "published-crate-exact-declarations", "crate_vcs_commit": vcs}


def khronos_selected_registry_notices(source):
    # Actual Linux Smithay normal build uses Api::Egl and Api::Gles2. The
    # generated bindings carry Khronos source terms; no XML bodies or ANGLE/
    # WebGL/Windows registry data are distributed here. Keep exact notices.
    for relative, pattern in (
        ("api_egl/api/egl.xml", rb"<!--(.*?)-->"),
        ("api/xml/gl.xml", rb"<comment>(.*?)</comment>"),
    ):
        raw = (source / relative).read_bytes()
        match = re.search(pattern, raw, re.S)
        if not match or b"Copyright" not in match.group(1) or b"The Khronos Group Inc." not in match.group(1):
            raise RuntimeError("Selected Khronos registry notice missing: " + relative)
        yield relative + " (exact notice text)", match.group(1), {
            "kind": "published-crate-selected-registry-notice", "source_sha256": digest(raw)}


def collect(dest, metadata):
    dest.mkdir(parents=True, exist_ok=True)
    rust = dest / "rust"
    bodies = rust / "NOTICE-BODIES"
    bodies.mkdir(parents=True, exist_ok=False)
    extras = json.loads((PINNED / "UPSTREAM.json").read_text())
    used, index = set(), []
    for package in selected_packages(metadata):
        name, version = package["name"], package["version"]
        key = f"{name} {version}"
        source = pathlib.Path(package["manifest_path"]).parent
        files = list(crate_notices(source, package))
        if key in extras:
            files.extend(exact_upstream_notices(source, package, extras, key))
            used.add(key)
        if key == "khronos_api 3.1.0":
            files.extend(khronos_selected_registry_notices(source))
        if not files:
            raise RuntimeError("Missing selected dependency notice: " + key)
        if not package.get("source") and key != "smithay 0.7.0":
            raise RuntimeError("Unexpected untracked selected dependency: " + key)
        entry = {"name": name, "version": version, "license": package.get("license"),
                 "authors": package.get("authors", []), "repository": package.get("repository"),
                 "notices": []}
        for path, body, origin in files:
            if not body:
                raise RuntimeError("Empty notice: " + key + "/" + path)
            sha = digest(body)
            if key == "smithay 0.7.0" and path == "LICENSE.txt":
                target = dest / "LICENSE-Smithay"
                if not target.is_file() or target.read_bytes() != body:
                    raise RuntimeError("Existing exact Smithay license differs")
            else:
                target = bodies / (sha + ".txt")
                if target.exists():
                    if target.read_bytes() != body:
                        raise RuntimeError("Notice digest collision")
                else:
                    target.write_bytes(body)
            entry["notices"].append({"source_path": path, "sha256": sha,
                "body": str(target.relative_to(dest)), "provenance": origin})
        index.append(entry)
    if used != set(extras):
        raise RuntimeError("Stale upstream notice mapping; update for exact selected graph")
    (rust / "INDEX.json").write_text(json.dumps(index, sort_keys=True, indent=2, ensure_ascii=False)+"\n")
    (rust / "README.txt").write_text(
        "Selected normal and build dependencies for x86_64 Linux. INDEX.json maps every "
        "package/source notice to its exact byte-deduplicated body and SHA-256. "
        "LICENSE-Smithay is retained at its existing package path. "
        "RUST-STDLIB-COPYRIGHT.html.gz retains the exact compiler catalog losslessly. "
        "System dynamic library notices are supplied by their own packages.\n")
    sysroot = pathlib.Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    catalog = next((p for p in (sysroot/"share/doc/rust/COPYRIGHT-library.html",
                              pathlib.Path("/usr/share/doc/rust/html/COPYRIGHT-library.html"),
                              pathlib.Path("/usr/share/licenses/rust/COPYRIGHT-library.html"))
                    if p.is_file() and p.stat().st_size), None)
    if catalog is None:
        raise RuntimeError("Build Rust standard library attribution unavailable")
    with catalog.open("rb") as src, (rust/"RUST-STDLIB-COPYRIGHT.html.gz").open("wb") as out:
        with gzip.GzipFile(filename="", mode="wb", fileobj=out, compresslevel=9, mtime=0) as packed:
            shutil.copyfileobj(src, packed, 65536)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("Usage: collect-release-notices.py package-license-dir")
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--offline", "--locked", "--format-version", "1",
        "--filter-platform", "x86_64-unknown-linux-gnu",
        "--manifest-path", str(ROOT/"Cargo.toml")], text=True))
    collect(pathlib.Path(sys.argv[1]), metadata)
