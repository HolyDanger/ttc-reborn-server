"""Patch only a decoded local test copy to use this computer through adb reverse.

The original APK is never modified. Run apktool with -s before this script,
then rebuild, zipalign and sign the test APK using a local development key.
"""
import hashlib
import argparse
from io import BytesIO
import json
from pathlib import Path
import re
import shutil
import struct
import sys
import xml.etree.ElementTree as ET
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / '.tools/python'))
from elftools.elf.elffile import ELFFile
from capstone import Cs, CS_ARCH_ARM64, CS_ARCH_ARM, CS_MODE_ARM, CS_MODE_THUMB


LOCAL_BOOTSTRAP_URL = 'http://127.0.0.1:08080'
BOOTSTRAP_URLS = re.compile(r'https?://apps(?:2(?:-hk)?|-ext)?\.outfit7\.com(?=[:/"\s]|$)')


def patch_bootstrap_smali(original, relative_name):
    """Keep test bootstrap local even when apps/hpl preferences cache remote URLs."""
    patched, count = BOOTSTRAP_URLS.subn(LOCAL_BOOTSTRAP_URL, original)
    pinned = 0
    if relative_name.replace('\\', '/') == 'com/outfit7/funnetworks/FunNetworks.smali':
        for method in ('getBaseUrl', 'getHplList'):
            declaration = f'.method public static {method}(Landroid/content/Context;)Ljava/lang/String;'
            pattern = re.compile(r'(?ms)^' + re.escape(declaration) + r'\n.*?^\.end method$')
            replacement = (declaration + '\n    .locals 1\n\n'
                           '    # Local test only: ignore stale remote apps/hpl without clearing identity.\n'
                           f'    const-string v0, "{LOCAL_BOOTSTRAP_URL}"\n\n'
                           '    return-object v0\n.end method')
            patched, replaced = pattern.subn(lambda _: replacement, patched)
            if replaced != 1:
                raise ValueError(f'Expected one {method} bootstrap getter, found {replaced}')
            pinned += replaced
    return patched, count, pinned


def prop_item_rows():
    """Removal (cost, seconds) pairs shared with the Rust server, index tL*3+ty."""
    rows = json.loads((ROOT / 'server/data/apk-prop-rules.json').read_text(encoding='utf-8'))['rows']
    if len(rows) != 30:
        raise ValueError('Expected 30 PropItem rows (10 Treehouse levels x 3 sizes)')
    pairs = [(row['cost'], row['seconds']) for row in rows]
    if any(not (0 <= value <= 0x7fffffff) for pair in pairs for value in pair):
        raise ValueError('PropItem cost/seconds must fit a non-negative int32')
    return pairs


def prop_item_helper(helper_address):
    """ARM64 helper: copy 30 (cost, seconds) pairs into the GOD PropItem rows.

    GOD+0x16d8/+0x16e0 are the begin/end pointers of a std::vector of 20-byte
    PropItem rows; InitFromCode pushes exactly 30 zero rows (stores to +0x16e0
    at 0x448168..0x448a04). Cost is row+4 and seconds row+8, as read by
    PropData::GetFoodRequiredForRemoving 0x53d560 and GetTimeInSecondsForRemoving
    0x53d530. The helper writes nothing unless the vector holds 600 bytes.
    x0 = GameObjectData; only caller-saved x9-x13 are used.
    """
    table_delta = 0x40 - 20  # adr sits at +20, the table at +0x40
    code = [
        0xf94b6c09,  # ldr x9, [x0, #0x16d8]   vector begin
        0xf94b700c,  # ldr x12, [x0, #0x16e0]  vector end
        0xcb09018c,  # sub x12, x12, x9
        0xf109619f,  # cmp x12, #600           30 rows x 20 bytes
        0x54000101,  # b.ne ret
        0x10000000 | ((table_delta & 3) << 29) | ((table_delta >> 2) << 5) | 10,  # adr x10, table
        0x528003cb,  # mov w11, #30
        0x28c1354c,  # ldp w12, w13, [x10], #8
        0x2900b52c,  # stp w12, w13, [x9, #4]
        0x91005129,  # add x9, x9, #20
        0x7100056b,  # subs w11, w11, #1
        0x54ffff81,  # b.ne back to ldp
        0xd65f03c0,  # ret
    ]
    blob = b''.join(struct.pack('<I', i) for i in code)
    decoded = [(i.mnemonic, i.op_str) for i in Cs(CS_ARCH_ARM64, CS_MODE_ARM).disasm(blob, helper_address)]
    expected = [('ldr', 'x9, [x0, #0x16d8]'), ('ldr', 'x12, [x0, #0x16e0]'),
                ('sub', 'x12, x12, x9'), ('cmp', 'x12, #0x258'),
                ('b.ne', f'#{helper_address + 48:#x}'),
                ('adr', f'x10, #{helper_address + 0x40:#x}'), ('mov', 'w11, #0x1e'),
                ('ldp', 'w12, w13, [x10], #8'), ('stp', 'w12, w13, [x9, #4]'),
                ('add', 'x9, x9, #0x14'), ('subs', 'w11, w11, #1'),
                ('b.ne', f'#{helper_address + 28:#x}'), ('ret', '')]
    if decoded != expected:
        raise ValueError(f'PropItem helper disassembly mismatch: {decoded}')
    return blob


# Teaser troops the original server sent in GOD iSinglePlayerData
# (ReadSinglePlayerMissionJson 0x4e9544, element {type, prankType, heroType,
# abilityType, level, amount}, unused types 100). InitFromCode leaves every
# mission without them, yet EventsSinglePlayer.scr SelectPrank/SelectUnit only
# find teaser cards (GetArmyCardWindowFrom*Prefix 0x65b6ec/0x65b770), so these
# events crash. Missions follow the events; level/amount are reconstructions.
TEASER_TROOPS = [
    (4, 7, (100, 0, 100, 100, 0, 3)),  # RocketTeaser: rocketman
    (5, 7, (5, 100, 100, 100, 0, 3)),  # WingsuitTeaser: wingsuit
    (6, 5, (100, 2, 100, 100, 0, 2)),  # StickyTeaser: stickygoo
]


def teaser_helper(helper_address, get_mission_info, emplace_back):
    """ARM64 helper: add each TEASER_TROOPS entry to an empty mission teaser list.

    GameObjectData::GetMissionInfo 0x4eb49c(GOD, episode, mission) reads only
    GOD+0x18c8; MissionInfo+0x48 is its vector<TeaserTroopInfo> (24 bytes, read
    by SinglePlayerUtil::GetTeaserPrankInfo 0x547d18) and
    vector::_M_emplace_back_aux 0x4ef4bc(vector, const TeaserTroopInfo&)
    appends one. A mission that already has teasers is left alone.
    x0 = GameObjectData; table of (episode, mission, 6 ints) at +0x80.
    """
    def bl(offset, target):
        return 0x94000000 | (((target - helper_address - offset) >> 2) & 0x3ffffff)
    table_delta = 0x80 - 20
    code = [
        0xa9bd7bfd,  # stp x29, x30, [sp, #-0x30]!
        0x910003fd,  # mov x29, sp
        0xa90153f3,  # stp x19, x20, [sp, #0x10]
        0xf90013f5,  # str x21, [sp, #0x20]
        0xaa0003f3,  # mov x19, x0
        0x10000000 | ((table_delta & 3) << 29) | ((table_delta >> 2) << 5) | 20,  # adr x20, table
        0x52800000 | (len(TEASER_TROOPS) << 5) | 21,  # mov w21, #entries
        0xaa1303e0,  # mov x0, x19
        0x29400a81,  # ldp w1, w2, [x20]
        bl(36, get_mission_info),
        0xb40000e0,  # cbz x0, next
        0xa944a408,  # ldp x8, x9, [x0, #0x48]
        0xeb09011f,  # cmp x8, x9
        0x54000081,  # b.ne next
        0x91012000,  # add x0, x0, #0x48
        0x91002281,  # add x1, x20, #8
        bl(64, emplace_back),
        0x91008294,  # next: add x20, x20, #32
        0x710006b5,  # subs w21, w21, #1
        0x54fffe81,  # b.ne loop
        0xf94013f5,  # ldr x21, [sp, #0x20]
        0xa94153f3,  # ldp x19, x20, [sp, #0x10]
        0xa8c37bfd,  # ldp x29, x30, [sp], #0x30
        0xd65f03c0,  # ret
    ]
    blob = b''.join(struct.pack('<I', i) for i in code)
    decoded = [(i.mnemonic, i.op_str) for i in Cs(CS_ARCH_ARM64, CS_MODE_ARM).disasm(blob, helper_address)]
    h = helper_address
    expected = [('stp', 'x29, x30, [sp, #-0x30]!'), ('mov', 'x29, sp'),
                ('stp', 'x19, x20, [sp, #0x10]'), ('str', 'x21, [sp, #0x20]'),
                ('mov', 'x19, x0'), ('adr', f'x20, #{h + 0x80:#x}'),
                ('mov', f'w21, #{len(TEASER_TROOPS)}'), ('mov', 'x0, x19'),
                ('ldp', 'w1, w2, [x20]'), ('bl', f'#{get_mission_info:#x}'),
                ('cbz', f'x0, #{h + 68:#x}'), ('ldp', 'x8, x9, [x0, #0x48]'),
                ('cmp', 'x8, x9'), ('b.ne', f'#{h + 68:#x}'),
                ('add', 'x0, x0, #0x48'), ('add', 'x1, x20, #8'),
                ('bl', f'#{emplace_back:#x}'), ('add', 'x20, x20, #0x20'),
                ('subs', 'w21, w21, #1'), ('b.ne', f'#{h + 28:#x}'),
                ('ldr', 'x21, [sp, #0x20]'), ('ldp', 'x19, x20, [sp, #0x10]'),
                ('ldp', 'x29, x30, [sp], #0x30'), ('ret', '')]
    if decoded != expected:
        raise ValueError(f'Teaser helper disassembly mismatch: {decoded}')
    table = b''.join(struct.pack('<8i', ep, mission, *troop) for ep, mission, troop in TEASER_TROOPS)
    return blob, table


def patch_native(path, builtin_defaults=False):
    with zipfile.ZipFile(ROOT / 'talking-tom-camp-1-8-16 (1).apk') as source:
        data = bytearray(source.read(path.relative_to(ROOT / '.tools/apk-decoded').as_posix()))
    original = bytes(data)
    elf = ELFFile(BytesIO(data))
    arm64 = elf.elfclass == 64
    branches = []
    names = ['_ZN16ServerConnection11GetProtocolEv']
    # The ARM32 URI builder calls GetProtocol; the ARM64 build inlines its choice.
    if arm64:
        names.append('_ZN16ServerConnection16GetServerURIBaseERi')
    for name in names:
        symbol = elf.get_section_by_name('.dynsym').get_symbol_by_name(name)[0]
        address = symbol['st_value']
        thumb = not arm64 and bool(address & 1)
        address &= ~1
        section = next(s for s in elf.iter_sections() if s['sh_addr'] <= address < s['sh_addr'] + s['sh_size'])
        offset = section['sh_offset'] + address - section['sh_addr']
        decoder = Cs(CS_ARCH_ARM64 if arm64 else CS_ARCH_ARM, CS_MODE_ARM if arm64 or not thumb else CS_MODE_THUMB)
        decoder.detail = True
        instructions = list(decoder.disasm(bytes(data[offset:offset + symbol['st_size']]), address))
        branch = next((i for i in instructions if i.mnemonic == 'cbz'), None)
        if branch is None:
            raise ValueError(f'No expected HTTP branch in {path}: {name}')
        target = branch.operands[-1].imm
        position = offset + branch.address - address
        if arm64:
            replacement = struct.pack('<I', 0x14000000 | (((target - branch.address) >> 2) & 0x3ffffff))
        elif thumb and branch.size == 2:
            replacement = struct.pack('<H', 0xe000 | (((target - branch.address - 4) >> 1) & 0x7ff))
        else:
            raise ValueError(f'Unsupported HTTP branch encoding in {path}')
        data[position:position + branch.size] = replacement
        branches.append(hex(branch.address))
    old_host = b'apps-ext.outfit7.com\0'
    new_host = b'127.0.0.1:' + b'8080'.rjust(len(old_host) - 11, b'0') + b'\0'
    count = data.count(old_host)
    if count != 1:
        raise ValueError(f'Expected one game host in {path}, found {count}')
    data = data.replace(old_host, new_host)
    old_base = b'apps.outfit7.com\0'
    new_base = b'127.0.0.1:' + b'8080'.rjust(len(old_base) - 11, b'0') + b'\0'
    assert len(new_base) == len(old_base) and len(new_host) == len(old_host)
    data = data.replace(old_base, new_base)
    if arm64:
        # Production inserts '-ext' in the SDK host. The local numeric host is
        # already the game server; return an owned copy of the input hostname.
        helper = elf.get_section_by_name('.dynsym').get_symbol_by_name('_Z24GetDomainPathWithExtHostSs')[0]
        helper_address = helper['st_value']
        helper_section = next(s for s in elf.iter_sections() if s['sh_addr'] <= helper_address < s['sh_addr'] + s['sh_size'])
        helper_offset = helper_section['sh_offset'] + helper_address - helper_section['sh_addr']
        # Verified std::string copy constructor target in this identified build.
        copy_constructor = 0xc8a5d0
        branch_instruction = 0x14000000 | (((copy_constructor - helper_address - 8) >> 2) & 0x3ffffff)
        data[helper_offset:helper_offset + 12] = bytes.fromhex('e10300aa e00308aa') + struct.pack('<I', branch_instruction)
        if builtin_defaults:
            # Experimental fallback selects the configuration initialization
            # compiled into the original APK, retaining its complete values.
            parse_symbol = elf.get_section_by_name('.dynsym').get_symbol_by_name('_ZN14GameObjectData9ParseDataEP5cJSONRSt6vectorISsSaISsEE')[0]
            parse_address = parse_symbol['st_value']
            parse_section = next(s for s in elf.iter_sections() if s['sh_addr'] <= parse_address < s['sh_addr'] + s['sh_size'])
            parse_offset = parse_section['sh_offset'] + parse_address - parse_section['sh_addr']
            init_address = elf.get_section_by_name('.dynsym').get_symbol_by_name('_ZN14GameObjectData12InitFromCodeEv')[0]['st_value']
            onload_address = elf.get_section_by_name('.dynsym').get_symbol_by_name('_ZN14GameObjectData6OnLoadEv')[0]['st_value']
            # InitFromCode zero-fills PropItem; the reconstructed removal rows
            # (server/data/apk-prop-rules.json) are copied in right after it.
            prop_helper_address = parse_address + 0x200
            prop_helper_offset = parse_offset + 0x200
            if parse_symbol['st_size'] < 0x240 + 30 * 8:
                raise ValueError('ParseData is too small for the PropItem helper')
            instructions = [0xa9be53f3,0xa9017bfd,0x910043fd,0xaa0003f3]
            def call(target):
                position = parse_address + len(instructions) * 4
                instructions.append(0x94000000 | (((target-position)>>2)&0x3ffffff))
            call(init_address)
            instructions.append(0xaa1303e0)
            call(prop_helper_address)
            instructions.append(0xaa1303e0)
            teaser_address = parse_address + 0x400
            teaser_offset = parse_offset + 0x400
            call(teaser_address)
            instructions.append(0xaa1303e0)
            call(onload_address)
            instructions.extend([0x52800020,0xa9417bfd,0xa8c253f3,0xd65f03c0])
            stub = b''.join(struct.pack('<I',i) for i in instructions)
            data[parse_offset:parse_offset+len(stub)]=stub
            prop_helper = prop_item_helper(prop_helper_address)
            data[prop_helper_offset:prop_helper_offset+len(prop_helper)] = prop_helper
            prop_table = b''.join(struct.pack('<ii', *pair) for pair in prop_item_rows())
            data[prop_helper_offset+0x40:prop_helper_offset+0x40+len(prop_table)] = prop_table
            branches.append(f'prop-item-rows:{prop_helper_address:#x}')
            symbols = elf.get_section_by_name('.dynsym')
            get_mission_info = symbols.get_symbol_by_name('_ZN14GameObjectData14GetMissionInfoEii')[0]['st_value']
            emplace_back = symbols.get_symbol_by_name('_ZNSt6vectorI15TeaserTroopInfoSaIS0_EE19_M_emplace_back_auxIJRKS0_EEEvDpOT_')[0]['st_value']
            if (get_mission_info, emplace_back) != (0x4eb49c, 0x4ef4bc) or parse_symbol['st_size'] < 0x480 + 32 * len(TEASER_TROOPS):
                raise ValueError('Teaser helper targets differ from the verified APK')
            teaser_code, teaser_table = teaser_helper(teaser_address, get_mission_info, emplace_back)
            data[teaser_offset:teaser_offset+len(teaser_code)] = teaser_code
            data[teaser_offset+0x80:teaser_offset+0x80+len(teaser_table)] = teaser_table
            branches.append(f'teaser-troops:{teaser_address:#x}')
            # Crash reports (SigActionReadDumpFile 0x3fc9cc) print only the
            # ucontext fault_address, which is 0 here. Print the saved SP/PC
            # (sigcontext sp/pc at ucontext+0xb0+0x100/0x108) instead.
            crash_load, crash_format = 0x3fc9cc, 0xca7a92
            if bytes(data[crash_load:crash_load+4]) != bytes.fromhex('e35b40f9') or data[crash_format:crash_format+18] != b'fault_address=%p \0':
                raise ValueError('Crash report formatter differs from the verified APK')
            data[crash_load:crash_load+4] = struct.pack('<I', 0xa95b13e3)  # ldp x3, x4, [sp, #0x1b0]
            data[crash_format:crash_format+18] = b'sp=%p pc=%p '.ljust(18, b'\0')
            branches.append(f'crash-report-pc:{crash_load:#x}')
            # The selector-grid meshes retain the actual camp rectangles even
            # though InitFromCode's MapBound rows are zero. Use the same
            # geometry-derived X/Y pairs as the Rust server (not square bounds).
            dimensions = json.loads((ROOT / 'server/data/apk-map-bounds.json').read_text())['dimensions']
            if len(dimensions) != 10 or dimensions[0] != [20, 15] or dimensions[-1] != [38, 38] or dimensions != sorted(dimensions):
                raise ValueError('Unexpected APK selector-grid bounds')
            repair_address = parse_address + 0x100
            repair_offset = parse_offset + 0x100
            # x22 is the original MapBound byte offset (0,8,...72).
            # Preserve nonzero downloaded bounds, otherwise load our pair.
            table_address = repair_address + 0x40
            adr_delta = table_address - (repair_address + 12)
            adr_x9 = 0x10000009 | ((adr_delta & 3) << 29) | ((adr_delta >> 2) << 5)
            repair = [0x2940252a,0x350000aa,0x35000089,adr_x9,0x8b160129,0x2940252a,0xd65f03c0]
            bounds_address = 0x500ee8
            bounds_section = next(s for s in elf.iter_sections() if s['sh_addr'] <= bounds_address < s['sh_addr'] + s['sh_size'])
            bounds_offset = bounds_section['sh_offset'] + bounds_address - bounds_section['sh_addr']
            expected = struct.pack('<I',repair[0])
            if bytes(data[bounds_offset:bounds_offset+4]) != expected:
                raise ValueError('MapBound load instruction differs from the verified APK')
            repair_bytes = b''.join(struct.pack('<I',i) for i in repair)
            decoded_repair = list(Cs(CS_ARCH_ARM64, CS_MODE_ARM).disasm(repair_bytes, repair_address))
            if [i.mnemonic for i in decoded_repair] != ['ldp','cbnz','cbnz','adr','add','ldp','ret']:
                raise ValueError('MapBound helper disassembly failed')
            data[repair_offset:repair_offset+len(repair_bytes)] = repair_bytes
            table_offset = repair_offset + 0x40
            table = b''.join(struct.pack('<ii', *pair) for pair in dimensions)
            data[table_offset:table_offset+len(table)] = table
            data[bounds_offset:bounds_offset+4] = struct.pack('<I',0x94000000 | (((repair_address-bounds_address)>>2)&0x3ffffff))
            branches.append(f'map-bounds-fallback:{bounds_address:#x}->{repair_address:#x}')
    path.write_bytes(data)
    return {'file': str(path.relative_to(ROOT)), 'game_hosts': count, 'protocol_branch_addresses': branches, 'original_sha256': hashlib.sha256(original).hexdigest(), 'patched_sha256': hashlib.sha256(data).hexdigest()}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--builtin-defaults',action='store_true',help='Experimental: use configuration initialization code inside the APK')
    parser.add_argument('--export-seed',action='store_true',help='Research only: load one-shot native starter profile exporter')
    parser.add_argument('--placement-debug',action='store_true',help='Research only: observe native placement coordinates')
    args=parser.parse_args()
    with (ROOT / 'talking-tom-camp-1-8-16 (1).apk').open('rb') as source:
        if hashlib.file_digest(source,'sha256').hexdigest()!='768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3':
            raise ValueError('Native patch map is valid only for the analyzed APK')
    decoded = ROOT / '.tools/apk-decoded'
    changes = []
    # DEX string IDs must remain sorted: rebuild changed Java bytecode from smali.
    # In-place URL replacement, even at equal length, violates that invariant.
    with zipfile.ZipFile(ROOT / 'talking-tom-camp-1-8-16 (1).apk') as source:
        for path in decoded.glob('classes*.dex'):
            path.write_bytes(source.read(path.name))
    source_smali = ROOT / '.tools/apk-smali/smali_classes3'
    destination_smali = decoded / 'smali_classes3'
    if not destination_smali.exists():
        shutil.copytree(source_smali,destination_smali)
    # These are the three classes containing the SDK bootstrap URL constants in
    # this hash-locked APK. Retain all other assembled classes unchanged.
    url_classes = [
        'com/outfit7/talkingtomcamp/MainActivity.smali',
        'com/outfit7/funnetworks/FunNetworks.smali',
        'com/outfit7/funnetworks/grid/GridManager.smali',
    ]
    for path in (source_smali / name for name in url_classes):
        original = path.read_text(encoding='utf-8')
        destination = destination_smali / path.relative_to(source_smali)
        if not destination.exists():
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, destination)
        patched, count, pinned = patch_bootstrap_smali(original, path.relative_to(source_smali).as_posix())
        if (args.export_seed or args.placement_debug) and path.name == 'MainActivity.smali' and 'talkingtomcamp' in str(path):
            anchor='    invoke-super {p0, p1}, Lcom/ideaworks3d/marmalade/LoaderActivity;->onCreate(Landroid/os/Bundle;)V'
            if original.count(anchor)!=1:
                raise ValueError('MainActivity initialization anchor changed')
            helper = 'ttc-seed-export' if args.export_seed else 'ttc-placement-debug'
            patched=patched.replace(anchor,anchor+f'\n\n    const-string v3, "{helper}"\n\n    invoke-static {{v3}}, Ljava/lang/System;->loadLibrary(Ljava/lang/String;)V')
            count+=1
        if count or pinned:
            if destination.read_text(encoding='utf-8') != patched:
                destination.write_text(patched, encoding='utf-8')
            changes.append({'file': str(path.relative_to(source_smali)), 'bootstrap_url_count': count, 'local_bootstrap_getters': pinned})
    (decoded / 'classes3.dex').unlink(missing_ok=True)
    if not args.export_seed:
        (decoded / 'lib/arm64-v8a/libttc-seed-export.so').unlink(missing_ok=True)
    if not args.placement_debug:
        (decoded / 'lib/arm64-v8a/libttc-placement-debug.so').unlink(missing_ok=True)
    for path in decoded.glob('lib/*/libnative-lib.so'):
        changes.append(patch_native(path,args.builtin_defaults))
    ET.register_namespace('android', 'http://schemas.android.com/apk/res/android')
    manifest_path = decoded / 'AndroidManifest.xml'
    tree = ET.parse(manifest_path)
    namespace = '{http://schemas.android.com/apk/res/android}'
    application = tree.getroot().find('application')
    application.set(namespace + 'usesCleartextTraffic', 'true')
    application.set(namespace + 'debuggable', 'true')
    application.set(namespace + 'label', 'Tom Camp Revival Test')
    for activity in application.findall('activity'):
        if activity.get(namespace + 'name') == 'com.outfit7.talkingtomcamp.MainActivity':
            activity.set(namespace + 'label', 'Tom Camp Revival Test')
    tree.write(manifest_path, encoding='utf-8', xml_declaration=True)
    output = ROOT / 'build/client-patch-report.json'
    output.parent.mkdir(exist_ok=True)
    output.write_text(json.dumps({'local_only': True, 'endpoint': 'http://127.0.0.1:8080', 'experimental_apk_builtin_defaults_arm64':args.builtin_defaults, 'research_seed_exporter':args.export_seed, 'changes': changes}, indent=2) + '\n', encoding='utf-8')
    print(output)


if __name__ == '__main__':
    main()
