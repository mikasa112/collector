#!/usr/bin/env python3
"""Rebuild the Langfang northbound map from its protocol and configured device files.

Uses only the standard library; --check validates without changing any workbook.
The approved dehumidifier allocation is U32 at 600/602, U16 at 604/605.
"""
import argparse
import csv
import io
import posixpath
import re
import zipfile
from collections import Counter
from pathlib import Path
from xml.etree import ElementTree as ET
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / 'config/北向/MODBUS_REGISTERS_廊坊储能柜.xlsx'
PROTOCOL = ROOT / 'config/北向/廊坊储能柜_EMU对外Modbus TCP协议_V2.0_扩展.xlsx'
PROJECT = ROOT / 'config/配置_英博_储能柜.xlsx'
REPORT = TARGET.with_name(TARGET.stem + '_核对.csv')
NS = {'s': 'http://schemas.openxmlformats.org/spreadsheetml/2006/main'}
RID = '{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id'


def workbook(path):
    result = {}
    with zipfile.ZipFile(path) as archive:
        strings = []
        if 'xl/sharedStrings.xml' in archive.namelist():
            strings = [''.join(t.text or '' for t in si.findall('.//s:t', NS))
                       for si in ET.fromstring(archive.read('xl/sharedStrings.xml'))]
        relations = {r.attrib['Id']: r.attrib['Target'] for r in
                     ET.fromstring(archive.read('xl/_rels/workbook.xml.rels'))}
        for sheet in ET.fromstring(archive.read('xl/workbook.xml')).find('s:sheets', NS):
            target = relations[sheet.attrib[RID]]
            target = target.lstrip('/') if target.startswith('/') else posixpath.normpath('xl/' + target)
            rows = []
            for row in ET.fromstring(archive.read(target)).findall('s:sheetData/s:row', NS):
                cells = {}
                for cell in row:
                    value = cell.find('s:v', NS)
                    value = value.text if value is not None else ''
                    if cell.get('t') == 's':
                        value = strings[int(value)]
                    elif cell.get('t') == 'inlineStr':
                        value = ''.join(t.text or '' for t in cell.findall('.//s:t', NS))
                    if value:
                        cells[re.sub(r'\d', '', cell.attrib['r'])] = value
                if cells:
                    rows.append((int(row.attrib['r']), cells))
            result[sheet.attrib['name']] = (target, rows)
    return result


def rewrite_zip(path, replacements):
    with zipfile.ZipFile(path) as archive:
        entries = [(entry, archive.read(entry.filename)) for entry in archive.infolist()]
    output = io.BytesIO()
    with zipfile.ZipFile(output, 'w') as archive:
        for entry, content in entries:
            archive.writestr(entry, replacements.get(entry.filename, content))
    temporary = path.with_suffix('.xlsx.tmp')
    temporary.write_bytes(output.getvalue())
    temporary.replace(path)


def normalize(name):
    return re.sub(r'\s', '', name)


def alarm_mappings(devices):
    """Mirror FaultDiagnosis's device/point order and nonzero-level filtering."""
    fault_source = (ROOT / 'collector-engine/src/emu/fault.rs').read_text()
    groups = re.findall(r'let (pcs|bcu|tms) = center\.read_many\(\s*"\1",\s*&\[([\d,\s]+)\]\s*,?\s*\)', fault_source)
    assert [dev for dev, _ in groups] == ['pcs', 'bcu', 'tms'], 'EMU告警展开顺序发生变化，请重新核对'
    result, audit = [], []
    next_id = 500
    for dev, ids in groups:
        source_file, source, points = devices[dev]
        for point_id in map(int, re.findall(r'\d+', ids)):
            matches = [(sn, pt) for sn, pt in points if int(pt['A']) == point_id]
            if not matches:
                continue
            assert len(matches) == 1, ('duplicate alarm source', dev, point_id)
            source_sheet, point = matches[0]
            if dev == 'bcu':
                frames = [fr for _, fr in source['报文'][1][1:] if int(fr['C'], 16) == int(point['C'], 16)]
                if not frames or frames[0].get('K') != '1':
                    continue
            elif point.get('L') == '0':
                continue
            definition = point.get('Q' if dev == 'bcu' else 'P', '')
            if not definition:
                continue
            lines = definition.strip().splitlines()
            assert len(lines) == 16, ('invalid alarm bits', dev, point_id)
            for bit, line in enumerate(lines):
                fields = line.strip().split('|')
                assert len(fields) >= 2, ('invalid bit', dev, point_id, bit)
                level = int(fields[2]) if len(fields) > 2 else 0
                if level not in (1, 2, 3):
                    continue
                zh, key = fields[:2]  # Runtime keeps spaces inside each field.
                assert zh.strip() and key.strip()
                emu_id = next_id
                next_id += 1
                if not 500 <= emu_id <= 2000:
                    continue
                name = f'{dev.upper()} {zh.strip()}'
                note = f'EMU告警点{emu_id}；来源{dev}点{point_id}（{point["B"]}）bit{bit}；告警等级{level}；0正常/1告警；按完整设备配置的EMU展开顺序编号'
                result.append([emu_id, name, 'DiscreteInputs', 'bool', 'AB', 1, 0,
                               'emu', emu_id, key, note])
                audit.append(['遥信', emu_id, name, '已映射', 'emu', emu_id, key,
                              source_file, source_sheet, point['B'], '', '', note])
    return result, audit


def alarm_sheet_xml(original, alarms):
    # Preserve the existing protocol header and legend; replace generated rows.
    root = ET.fromstring(original)
    header = re.search(r'<row\b[^>]*\br="2"[^>]*>.*?</row>', original, re.S).group()
    legend_cell = re.search(r'<c\b[^>]*\br="J5"[^>]*>.*?</c>', original, re.S)
    styles = {re.sub(r'\d', '', c.attrib['r']): c.get('s', '0')
              for r in root.findall('s:sheetData/s:row', NS) for c in r if c.get('r', '').endswith('3')}
    rows = [header]
    for rownum, alarm in enumerate(alarms, 3):
        level = int(re.search(r'告警等级(\d)', alarm[10])[1])
        values = {'B': alarm[1], 'C': alarm[0], 'D': 'bool', 'E': 1,
                  'G': '0：正常；1：告警', 'H': level}
        cells = []
        for col, value in values.items():
            attrs = f'r="{col}{rownum}" s="{styles.get(col, "0")}"'
            if isinstance(value, int):
                cells.append(f'<c {attrs}><v>{value}</v></c>')
            else:
                cells.append(f'<c {attrs} t="inlineStr"><is><t>{escape(value)}</t></is></c>')
        if rownum == 5 and legend_cell:
            cells.append(legend_cell.group())
        rows.append(f'<row r="{rownum}">' + ''.join(cells) + '</row>')
    xml = re.sub(r'<sheetData>.*?</sheetData>', '<sheetData>' + ''.join(rows) + '</sheetData>', original, flags=re.S)
    xml = re.sub(r'<dimension ref="[^"]+"\s*/>', f'<dimension ref="B2:J{len(alarms)+2}"/>', xml)
    return xml.encode()


def build():
    protocol, project = workbook(PROTOCOL), workbook(PROJECT)
    devices = {}
    for _, config in project['config'][1][1:]:
        dev = config['B']
        if dev == 'gpio':
            continue
        source = workbook(ROOT / config['E'])
        points = []
        for sheet, (_, rows) in source.items():
            if sheet not in ('遥测', '遥调', '遥控', '遥信', '信号'):
                continue
            for _, point in rows[1:]:
                points.append((sheet, point))
        devices[dev] = (config['E'], source, points)
    emu = {int(i): key for i, key in re.findall(
        r'point!\(\w+,\s*(\d+),\s*"([^"]+)"\)',
        (ROOT / 'collector-engine/src/emu/mod.rs').read_text())}
    emu_ids = {100: 1, 101: 2, 102: 3, 1000: 7, 1001: 8, 1002: 9,
               1003: 11, 1004: 12, 1005: 13, 1006: 14, 1007: 15,
               1008: 16, 1009: 6, 1010: 4, 1011: 5}
    dehum = {'除湿机状态': 600, '除湿机故障': 602, '除湿机温度': 604, '除湿机湿度': 605}
    aliases = {1100: '运行模式选择', 1101: '恒压充电电压设定值',
               1102: '恒流充电电流设定值', 1103: '恒功率有功功率期望（三相三线制）',
               1104: '恒功率无功功率期望（三相三线制）', 1105: '并离网设置',
               1106: '离网输出电压给定（三相三线制）', 1107: '离网输出频率给定'}
    mappings, audit, protocol_changes = [], [], {}
    for sheet in ('遥测', '遥调'):
        for rownum, item in protocol[sheet][1][1:]:
            if not item.get('C', '').isdigit():
                continue
            original_address = int(item['C'])
            name = item['B']
            address = dehum.get(name, original_address)
            regtype = 'InputRegisters' if sheet == '遥测' else 'HoldingRegisters'
            dtype = item['D'].replace('S', 'I')
            scale = float(item.get('E', '1'))
            notes = []
            if name == '保留':
                audit.append([sheet, address, name, '保留，不配置下发映射', '', '', '', '', '', '', '', '', '协议保留地址，不映射到真实控制点'])
                continue
            if name in dehum and address != original_address:
                protocol_changes[f'C{rownum}'] = address
            if name in dehum:
                notes.append('用户确认：保留U32状态/故障，地址按600/602/604/605排列')
            if address in emu_ids:
                dev, point_id = 'emu', emu_ids[address]
                key, source_name = emu[point_id], name
                source_file, source_sheet, unit = 'collector-engine/src/emu/mod.rs', '内置点位', item.get('F', '')
            else:
                dev = ('pcs' if 200 <= address < 300 or 1100 <= address < 1200 else
                       'bcu' if 300 <= address < 400 or 1200 <= address < 1300 else
                       'tms' if 500 <= address < 600 else 'dehum' if name in dehum else 'fire')
                source_file, source, points = devices[dev]
                wanted = aliases.get(address, name.replace('除湿机', '').removeprefix('消防'))
                matches = [(sn, pt) for sn, pt in points if normalize(pt['B']) == normalize(wanted)
                           and sn == ('信号' if dev == 'bcu' else sheet)]
                assert len(matches) == 1, (sheet, address, name, 'source not unique', matches)
                source_sheet, point = matches[0]
                point_id, source_name = int(point['A']), point['B']
                key = point['O' if dev == 'bcu' else 'M']
                source_type = point['H' if dev == 'bcu' else 'C']
                source_scale = float(point['I' if dev == 'bcu' else 'J'])
                unit = point.get('K' if dev == 'bcu' else 'D', '')
                assert dev == 'bcu' or point.get('L') != '0', ('disabled source', dev, point_id)
                if dev == 'bcu':
                    frames = [fr for _, fr in source['报文'][1][1:] if int(fr['C'], 16) == int(point['C'], 16)]
                    assert len(frames) == 1 and frames[0].get('K') == '1', ('invalid CAN frame', point_id)
                    if sheet == '遥调' and frames[0]['H'] != 'EMS':
                        notes.append('源CAN报文为BMS→EMS周期上报；按协议映射，参数写入能力需设备端确认')
                elif sheet == '遥调':
                    assert point['G'] == 'HoldingRegisters'
                if source_type != dtype:
                    notes.append(f'协议类型{dtype}，源点类型{source_type}；保留协议类型，负温度解释需确认')
                if source_scale != scale:
                    notes.append(f'源点系数{source_scale:g}，北向系数{scale:g}；按工程值转换')
                if not item.get('E'):
                    assert source_scale == 1
                    notes.append('协议系数留空，按源点无缩放填1')
            notes.extend(f'{label}：{item[col]}' for col, label in [('G', '枚举'), ('H', '协议说明')] if item.get(col))
            note = '；'.join(notes)
            mapping = [address, name, regtype, dtype, 'ABCD' if dtype.endswith('32') else 'AB',
                       scale, 0, dev, point_id, key, note]
            mappings.append(mapping)
            audit.append([sheet, address, name, '已映射', dev, point_id, key, source_file,
                          source_sheet, source_name, item.get('F', ''), unit, note])
    alarms, alarm_audit = alarm_mappings(devices)
    mappings.extend(alarms)
    audit.extend(alarm_audit)
    occupied = {}
    for row in mappings:
        assert row[5] > 0 and all(str(v) for v in row[:10])
        for address in range(row[0], row[0] + (2 if row[3].endswith('32') else 1)):
            slot = (row[2], address)
            assert slot not in occupied, ('overlap', slot, occupied.get(slot), row[1])
            occupied[slot] = row[1]
    return mappings, audit, protocol['遥测'][0], protocol_changes


def sheet_data(mappings, original):
    # Keep the original header and cell styles, but remove all obsolete mappings.
    root = ET.fromstring(original)
    old_rows = root.findall('s:sheetData/s:row', NS)
    header = re.search(r'<row\b[^>]*\br="1"[^>]*>.*?</row>', original, re.S).group()
    styles = {re.sub(r'\d', '', c.attrib['r']): c.get('s', '0') for c in old_rows[1]}
    output = [header]
    for number, values in enumerate(mappings, 2):
        cells = []
        for i, value in enumerate(values):
            col = chr(65 + i)
            attrs = f'r="{col}{number}" s="{styles.get(col, "0")}"'
            if isinstance(value, (int, float)):
                cells.append(f'<c {attrs}><v>{value:g}</v></c>')
            elif value:
                cells.append(f'<c {attrs} t="inlineStr"><is><t xml:space="preserve">{escape(value)}</t></is></c>')
        output.append(f'<row r="{number}">' + ''.join(cells) + '</row>')
    xml = re.sub(r'<sheetData>.*?</sheetData>', '<sheetData>' + ''.join(output) + '</sheetData>', original, flags=re.S)
    xml = re.sub(r'<dimension ref="[^"]+"\s*/>', f'<dimension ref="A1:K{len(mappings)+1}"/>', xml)
    xml = re.sub(r'topLeftCell="[^"]+"', 'topLeftCell="B2"', xml)
    xml = re.sub(r'<selection\b[^>]*/>', '', xml)
    xml = re.sub(r'<autoFilter\b[^>]*/>', '', xml)
    return xml.encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    mappings, audit, protocol_sheet, changes = build()
    if args.check:
        actual = workbook(TARGET)['北向'][1][1:]
        assert len(actual) == len(mappings), ('row count', len(actual), len(mappings))
        for (_, actual_row), expected in zip(actual, mappings):
            for i, value in enumerate(expected):
                found = actual_row.get(chr(65+i), '')
                assert (float(found) == value if isinstance(value, (int, float)) else found == value), (actual_row, i, value)
        assert not changes, ('protocol addresses not synchronized', changes)
        alarms = [r for r in mappings if r[2] == 'DiscreteInputs']
        protocol_alarms = [r for _, r in workbook(PROTOCOL)['遥信'][1] if r.get('C', '').isdigit()]
        assert len(protocol_alarms) == len(alarms)
        for actual, expected in zip(protocol_alarms, alarms):
            assert int(actual['C']) == expected[0] and actual['B'] == expected[1]
            assert actual['D'] == 'bool' and actual['E'] == '1'
            assert int(actual['H']) == int(re.search(r'告警等级(\d)', expected[10])[1])
    else:
        target_sheet = workbook(TARGET)['北向'][0]
        with zipfile.ZipFile(TARGET) as archive:
            xml = archive.read(target_sheet).decode()
        rewrite_zip(TARGET, {target_sheet: sheet_data(mappings, xml)})
        alarm_sheet = workbook(PROTOCOL)['遥信'][0]
        with zipfile.ZipFile(PROTOCOL) as archive:
            xml = archive.read(protocol_sheet).decode()
            alarm_xml = archive.read(alarm_sheet).decode()
        replacements = {alarm_sheet: alarm_sheet_xml(alarm_xml, [r for r in mappings if r[2] == 'DiscreteInputs'])}
        if changes:
            for cell, value in changes.items():
                pattern = rf'(<c\b[^>]*\br="{cell}"[^>]*>.*?<v>)[^<]*(</v>)'
                xml, count = re.subn(pattern, lambda m: m[1] + str(value) + m[2], xml, flags=re.S)
                assert count == 1, ('cell update', cell)
            replacements[protocol_sheet] = xml.encode()
        rewrite_zip(PROTOCOL, replacements)
        with REPORT.open('w', encoding='utf-8-sig', newline='') as f:
            writer = csv.writer(f)
            writer.writerow(['协议表', '北向地址', '协议名称', '处理', '设备', '点号', '键', '来源文件', '来源表', '来源点名', '协议单位', '来源单位', '核对说明'])
            writer.writerows(audit)
    print('有效映射:', len(mappings), dict(Counter(r[2] for r in mappings)))
    print('设备分布:', dict(Counter(r[7] for r in mappings)))
    print('协议保留地址:', [r[1] for r in audit if r[3] != '已映射'])
    print('校验通过：来源点号/键、源点启用、寄存器范围无重叠、协议字段一致')


if __name__ == '__main__':
    main()
