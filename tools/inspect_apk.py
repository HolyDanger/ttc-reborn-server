"""Read-only APK inspection using the Python standard library.

Does not execute APK contents, contact game services, or import reference code.
Usage: py -3.13 tools/inspect_apk.py <apk> --out analysis [--reference <zip>]
"""

import argparse
import ast
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import struct
import zipfile


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def string_pool(data, start):
    _, header_size, _ = struct.unpack_from("<HHI", data, start)
    count, _, flags, strings_start, _ = struct.unpack_from("<IIIII", data, start + 8)

    def length(offset, utf8):
        if utf8:
            value = data[offset]
            return (((value & 127) << 8) | data[offset + 1], offset + 2) if value & 128 else (value, offset + 1)
        value = struct.unpack_from("<H", data, offset)[0]
        return (((value & 32767) << 16) | struct.unpack_from("<H", data, offset + 2)[0], offset + 4) if value & 32768 else (value, offset + 2)

    result = []
    for index in range(count):
        relative = struct.unpack_from("<I", data, start + header_size + index * 4)[0]
        offset = start + strings_start + relative
        size, offset = length(offset, bool(flags & 256))
        if flags & 256:
            size, offset = length(offset, True)
            result.append(data[offset:offset + size].decode("utf-8", "replace"))
        else:
            result.append(data[offset:offset + size * 2].decode("utf-16le", "replace"))
    return result


def manifest_nodes(data):
    strings = []
    nodes = []
    offset = struct.unpack_from("<H", data, 2)[0]
    while offset + 8 <= len(data):
        kind, header_size, chunk_size = struct.unpack_from("<HHI", data, offset)
        if chunk_size < header_size or offset + chunk_size > len(data):
            raise ValueError("Invalid binary XML chunk")
        if kind == 1:
            strings = string_pool(data, offset)
        elif kind == 0x102:
            ext = offset + header_size
            _, name_index, attr_start, attr_size, count = struct.unpack_from("<IIHHH", data, ext)
            attrs = {}
            for index in range(count):
                position = ext + attr_start + index * attr_size
                _, key, raw, _, _, value_type, value = struct.unpack_from("<IIIHBBI", data, position)
                if raw != 0xffffffff:
                    decoded = strings[raw]
                elif value_type == 3:
                    decoded = strings[value]
                elif value_type == 0x12:
                    decoded = bool(value)
                elif value_type in (0x10, 0x11):
                    decoded = value
                else:
                    decoded = {"type": value_type, "value": value}
                attrs[strings[key]] = decoded
            nodes.append({"tag": strings[name_index], "attributes": attrs})
        offset += chunk_size
    return nodes


def ascii_strings(data, minimum=5):
    return [(match.start(), match.group().decode("ascii")) for match in re.finditer(rb"[\x20-\x7e]{%d,}" % minimum, data)]


def dex_classes(data):
    """Return class inheritance metadata; does not decompile or execute bytecode."""
    if not data.startswith(b"dex\n"):
        raise ValueError("Expected DEX")
    count, offset = struct.unpack_from("<II", data, 56)
    strings = []
    for index in range(count):
        position = struct.unpack_from("<I", data, offset + index * 4)[0]
        while data[position] & 128:
            position += 1
        position += 1
        strings.append(data[position:data.index(0, position)].decode("utf-8", "replace"))
    count, offset = struct.unpack_from("<II", data, 64)
    types = [strings[struct.unpack_from("<I", data, offset + index * 4)[0]] for index in range(count)]
    count, offset = struct.unpack_from("<II", data, 96)
    result = []
    for index in range(count):
        class_index, _, parent_index = struct.unpack_from("<III", data, offset + index * 32)
        result.append({"name": types[class_index], "parent": types[parent_index] if parent_index != 0xffffffff else None})
    return result


def elf_sections(data):
    if data[:4] != b"\x7fELF" or data[5] != 1:
        raise ValueError("Expected little-endian ELF")
    is64 = data[4] == 2
    if is64:
        section_offset = struct.unpack_from("<Q", data, 40)[0]
        entry_size, count, names_index = struct.unpack_from("<HHH", data, 58)
        fmt = "<IIQQQQIIQQ"
    else:
        section_offset = struct.unpack_from("<I", data, 32)[0]
        entry_size, count, names_index = struct.unpack_from("<HHH", data, 46)
        fmt = "<IIIIIIIIII"
    raw = [struct.unpack_from(fmt, data, section_offset + index * entry_size) for index in range(count)]
    names_header = raw[names_index]
    names = data[names_header[4]:names_header[4] + names_header[5]]
    sections = []
    for item in raw:
        end = names.find(b"\0", item[0])
        sections.append({"name": names[item[0]:end].decode("ascii", "replace"), "type": item[1], "address": item[3], "offset": item[4], "size": item[5], "link": item[6], "entry_size": item[9]})
    return sections


def native_findings(name, data):
    strings = ascii_strings(data)
    topics = {
        "network": r"NetworkManager|HttpRequest|RequestBuilder|ResponseParser|/api/|apps-ext|https?://[^ ]*outfit7",
        "serialization": r"GameObjectData.*Json|DTO.*(Json|FromJson|ToJson)|Json.*Serializable",
        "crypto": r"^_ZN10Encryption|AES/(CBC|ECB)|AES-.*CBC|DHInit|DHCheck|DHCompute",
        "engine": r"GameEngine2|Starlite|GS_WaterFun|SDL_main|Java_.*(Main|Native|WaterFun)",
    }
    result = {"file": name, "size": len(data), "elf_class": data[4], "machine": struct.unpack_from("<H", data, 18)[0], "sections": elf_sections(data), "topics": {}}
    for key, pattern in topics.items():
        regex = re.compile(pattern, re.I)
        result["topics"][key] = [{"offset": hex(offset), "value": value} for offset, value in strings if regex.search(value)]
    result["endpoints"] = sorted(set(value for _, value in strings if re.fullmatch(r"/api/[^\s]+", value)))
    return result


def reference_findings(path):
    with zipfile.ZipFile(path) as archive:
        source = archive.read("apps-ext_MITMPROXY.py").decode("utf-8-sig").replace("\r\r\n", "\n").replace("\r\n", "\n")
        tree = ast.parse(source)
        constants = [node.value for node in ast.walk(tree) if isinstance(node, ast.Constant) and isinstance(node.value, str)]
        imports = sorted({node.module for node in ast.walk(tree) if isinstance(node, ast.ImportFrom)} | {item.name for node in ast.walk(tree) if isinstance(node, ast.Import) for item in node.names})
        assignments = []
        for node in ast.walk(tree):
            if isinstance(node, ast.Assign):
                for target in node.targets:
                    if isinstance(target, ast.Name) and target.id in {"DEFAULT_PID", "FLOW_STATE", "STUBS"}:
                        try:
                            assignments.append({"name": target.id, "line": node.lineno, "value": ast.literal_eval(node.value)})
                        except (ValueError, TypeError):
                            assignments.append({"name": target.id, "line": node.lineno, "value": "dynamic expression"})
        templates = {}
        for name in archive.namelist():
            if name.endswith("_body.txt") or name in {"start_body.txt", "config_body_GET.txt", "config_body_POST.txt"}:
                content = archive.read(name).decode("utf-8-sig")
                placeholders = sorted(set(re.findall(r"\{\{([^}]+)\}\}", content)))
                substituted = re.sub(r'"\{\{[^}]+\}\}"', '"PLACEHOLDER"', content)
                substituted = re.sub(r"\{\{[^}]+\}\}", "0", substituted)
                try:
                    parsed = json.loads(substituted)
                    keys = sorted(parsed) if isinstance(parsed, dict) else []
                    templates[name] = {"placeholders": placeholders, "root_keys": keys}
                except json.JSONDecodeError:
                    templates[name] = {"placeholders": placeholders, "json": False}
        stubs = next(item["value"] for item in assignments if item["name"] == "STUBS")
        functions = [{"name": node.name, "line": node.lineno} for node in ast.walk(tree) if isinstance(node, ast.FunctionDef)]
        function_names = {item["name"] for item in functions}
        referenced_files = {name for route in stubs for name in route[3:5] if name}
        return {"archive": path.name, "sha256": sha256(path), "executed": False, "files": [{"name": info.filename, "size": info.file_size} for info in archive.infolist()], "imports": imports, "functions": functions, "assignments": assignments, "paths": sorted(set(value for value in constants if value.startswith(("/api/", "/v1/", "/rest/")))), "templates": templates, "missing_referenced_files": sorted(referenced_files - set(archive.namelist())), "missing_pre_handlers": sorted({route[-1] for route in stubs if route[-1]} - function_names), "persistence_imports": [name for name in imports if name and re.search(r"sqlite|sqlalchemy|psycopg|redis", name)]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk", type=Path)
    parser.add_argument("--out", type=Path, default=Path("analysis"))
    parser.add_argument("--reference", type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)

    def write(name, value):
        (args.out / name).write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    with zipfile.ZipFile(args.apk) as archive:
        entries = [{"name": item.filename, "size": item.file_size, "compressed": item.compress_size} for item in archive.infolist()]
        nodes = manifest_nodes(archive.read("AndroidManifest.xml"))
        native = [native_findings(item["name"], archive.read(item["name"])) for item in entries if item["name"].endswith("/libnative-lib.so")]
        inventory = {"apk": args.apk.name, "sha256": sha256(args.apk), "size": args.apk.stat().st_size, "entry_count": len(entries), "abis": sorted({item["name"].split("/")[1] for item in entries if item["name"].startswith("lib/")}), "asset_extensions": dict(Counter(Path(item["name"]).suffix for item in entries if item["name"].startswith("assets/"))), "entries": entries}
        write("apk-inventory.json", inventory)
        write("apk-manifest.json", nodes)
        write("native-findings.json", native)
        class_metadata = []
        for item in entries:
            if re.fullmatch(r"classes\d*\.dex", item["name"]):
                for definition in dex_classes(archive.read(item["name"])):
                    if definition["name"].startswith(("Lcom/outfit7/talkingtomcamp/", "Lcom/ideaworks3d/marmalade/", "Lorg/libsdl/app/")):
                        class_metadata.append({"file": item["name"], **definition})
        write("android-classes.json", class_metadata)
        endpoints = sorted(set(value for item in native for value in item["endpoints"]))
        (args.out / "endpoints.txt").write_text("\n".join(endpoints) + "\n", encoding="utf-8")
    if args.reference:
        write("reference-audit.json", reference_findings(args.reference))
    print(json.dumps({"apk": args.apk.name, "sha256": inventory["sha256"], "manifest": [item for item in nodes if item["tag"] in {"manifest", "uses-sdk", "application", "activity"}][:8], "abis": inventory["abis"], "native_endpoint_count": len(endpoints), "output": str(args.out.resolve())}, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
