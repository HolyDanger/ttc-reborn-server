"""Inspect exported ARM64 functions and annotate nearby string references."""
import argparse
from io import BytesIO
from pathlib import Path
import sys
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / '.tools/python'))
from elftools.elf.elffile import ELFFile
from capstone import Cs, CS_ARCH_ARM64, CS_MODE_ARM
from capstone.arm64 import ARM64_OP_REG, ARM64_OP_IMM


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('patterns', nargs='+')
    parser.add_argument('--out', default='analysis/native/probe.txt')
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    with zipfile.ZipFile(root / 'talking-tom-camp-1-8-16 (1).apk') as archive:
        data = archive.read('lib/arm64-v8a/libnative-lib.so')
    elf = ELFFile(BytesIO(data))
    sections = list(elf.iter_sections())
    symbols = list(elf.get_section_by_name('.dynsym').iter_symbols())
    symbols_by_address = {s['st_value']: s.name for s in symbols if s['st_value'] and s.name}
    plt = elf.get_section_by_name('.plt')
    relocations = elf.get_section_by_name('.rela.plt')
    if plt and relocations:
        for index, relocation in enumerate(relocations.iter_relocations()):
            symbol = elf.get_section(relocations['sh_link']).get_symbol(relocation['r_info_sym'])
            symbols_by_address[plt['sh_addr'] + 32 + index * 16] = symbol.name + '@plt'

    def offset_for(address):
        for section in sections:
            if section['sh_type'] != 'SHT_NOBITS' and section['sh_addr'] <= address < section['sh_addr'] + section['sh_size']:
                return section['sh_offset'] + address - section['sh_addr']

    def string_at(address):
        offset = offset_for(address)
        if offset is None:
            return None
        raw = data[offset:offset + 200]
        raw = raw.split(b'\0', 1)[0]
        if raw and all(32 <= c < 127 or c in (9, 10, 13) for c in raw):
            return repr(raw.decode('ascii'))

    decoder = Cs(CS_ARCH_ARM64, CS_MODE_ARM)
    decoder.detail = True
    output = []
    for symbol in symbols:
        if not symbol['st_size'] or symbol['st_info']['type'] != 'STT_FUNC' or not any(pattern in symbol.name for pattern in args.patterns):
            continue
        offset = offset_for(symbol['st_value'])
        if offset is None:
            continue
        output.append(f'\n{symbol.name} address={symbol["st_value"]:#x} size={symbol["st_size"]}')
        registers = {}
        for ins in decoder.disasm(data[offset:offset + symbol['st_size']], symbol['st_value']):
            operands = ins.operands
            comment = ''
            if ins.mnemonic in ('adrp', 'adr') and len(operands) == 2:
                registers[ins.reg_name(operands[0].reg)] = operands[1].imm
            elif ins.mnemonic == 'add' and len(operands) == 3 and operands[0].type == ARM64_OP_REG and operands[1].type == ARM64_OP_REG and operands[2].type == ARM64_OP_IMM:
                source = ins.reg_name(operands[1].reg)
                destination = ins.reg_name(operands[0].reg)
                if source in registers:
                    value = registers[source] + (operands[2].imm << operands[2].shift.value)
                    registers[destination] = value
                    text = string_at(value)
                    if text:
                        comment = f' ; {value:#x} {text}'
                else:
                    registers.pop(destination, None)
            elif ins.mnemonic in ('bl', 'b') and operands and operands[0].type == ARM64_OP_IMM:
                target = operands[0].imm
                comment = ' ; ' + symbols_by_address.get(target, hex(target))
                if ins.mnemonic == 'bl':
                    for index in range(19):
                        registers.pop(f'x{index}', None)
                        registers.pop(f'w{index}', None)
            elif ins.mnemonic == 'mov' and len(operands) == 2 and operands[0].type == ARM64_OP_REG:
                destination = ins.reg_name(operands[0].reg)
                if operands[1].type == ARM64_OP_REG and ins.reg_name(operands[1].reg) in registers:
                    registers[destination] = registers[ins.reg_name(operands[1].reg)]
                else:
                    registers.pop(destination, None)
            output.append(f'{ins.address:08x}: {ins.mnemonic:8} {ins.op_str}{comment}')
    path = root / args.out
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text('\n'.join(output) + '\n', encoding='utf-8')
    print(f'{len(output)} lines written to {path}')


if __name__ == '__main__':
    main()
