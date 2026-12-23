#!/usr/bin/env python3
"""Export the project/program/devices/config workbook to collector JSON (stdlib only)."""
from __future__ import annotations

import argparse
from dataclasses import dataclass
from decimal import Decimal, InvalidOperation
import ipaddress
import json
import os
from pathlib import Path
import posixpath
import re
import sys
import tempfile
from typing import Callable
from xml.etree import ElementTree as ET
from zipfile import BadZipFile, ZipFile

NS = {"m": "http://schemas.openxmlformats.org/spreadsheetml/2006/main"}
REL_NS = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
DEFAULT_SOURCE = Path("config/配置_开发机_测试.xlsx")


class ConfigError(ValueError):
    pass


@dataclass(frozen=True)
class Row:
    sheet: str
    number: int
    values: dict[str, str]

    def text(self, key: str) -> str:
        return self.values.get(key, "").strip()

    def fail(self, message: str) -> None:
        raise ConfigError(f"{self.sheet} 第 {self.number} 行: {message}")


def cell_position(ref: str) -> tuple[int, int]:
    match = re.fullmatch(r"([A-Z]+)([1-9][0-9]*)", ref)
    if not match:
        raise ConfigError(f"无效单元格地址: {ref}")
    col = 0
    for char in match[1]:
        col = col * 26 + ord(char) - ord("A") + 1
    return int(match[2]), col


class Workbook:
    """Read OOXML strings, booleans, numbers and merged cells; never execute formulas."""
    def __init__(self, archive: ZipFile):
        self.archive = archive
        self.strings = []
        if "xl/sharedStrings.xml" in archive.namelist():
            root = ET.fromstring(archive.read("xl/sharedStrings.xml"))
            self.strings = ["".join(n.text or "" for n in item.iterfind(".//m:t", NS))
                            for item in root.findall("m:si", NS)]
        rels = ET.fromstring(archive.read("xl/_rels/workbook.xml.rels"))
        targets = {r.attrib["Id"]: r.attrib["Target"] for r in rels
                   if r.attrib.get("TargetMode") != "External"}
        root = ET.fromstring(archive.read("xl/workbook.xml"))
        self.sheets = {}
        for sheet in root.findall("m:sheets/m:sheet", NS):
            name = sheet.attrib["name"]
            if name in self.sheets:
                raise ConfigError(f"重复工作表: {name}")
            target = targets[sheet.attrib[f"{{{REL_NS}}}id"]]
            target = posixpath.normpath(target.lstrip("/") if target.startswith("/")
                                        else posixpath.join("xl", target))
            if not target.startswith("xl/"):
                raise ConfigError(f"无效工作表路径: {name}")
            self.sheets[name] = target

    def rows(self, name: str, required: set[str], allowed: set[str]) -> list[Row]:
        if name not in self.sheets:
            raise ConfigError(f"缺少工作表: {name}")
        root = ET.fromstring(self.archive.read(self.sheets[name]))
        grid = {}
        for cell in root.findall("m:sheetData/m:row/m:c", NS):
            ref = cell.attrib["r"]
            if cell.find("m:f", NS) is not None:
                raise ConfigError(f"{name}!{ref}: 不支持公式，请填写实际值")
            kind = cell.attrib.get("t")
            raw = cell.findtext("m:v", "", NS)
            if kind == "s":
                value = self.strings[int(raw)]
            elif kind == "inlineStr":
                value = "".join(n.text or "" for n in cell.iterfind(".//m:t", NS))
            elif kind == "b":
                value = {"1": "true", "0": "false"}.get(raw)
                if value is None:
                    raise ConfigError(f"{name}!{ref}: 无效布尔值")
            elif kind == "e":
                raise ConfigError(f"{name}!{ref}: Excel 错误值 {raw}")
            else:
                value = raw
            if value.strip():
                grid[cell_position(ref)] = value.strip()
        for merge in root.findall("m:mergeCells/m:mergeCell", NS):
            start, end = merge.attrib["ref"].split(":")
            r1, c1 = cell_position(start)
            r2, c2 = cell_position(end)
            anchor = grid.get((r1, c1))
            if anchor is not None:
                for row in range(r1, r2 + 1):
                    for col in range(c1, c2 + 1):
                        grid[(row, col)] = anchor
        if not grid:
            raise ConfigError(f"{name}: 缺少表头")
        header_row = min(row for row, _ in grid)
        headers = {col: value for (row, col), value in grid.items() if row == header_row}
        names = list(headers.values())
        if len(set(names)) != len(names):
            raise ConfigError(f"{name}: 表头重复")
        if required - set(names):
            raise ConfigError(f"{name}: 缺少列 {sorted(required - set(names))}")
        if set(names) - allowed:
            raise ConfigError(f"{name}: 未知列 {sorted(set(names) - allowed)}")
        result = []
        for number in sorted({row for row, _ in grid if row > header_row}):
            if any(col not in headers for row, col in grid if row == number):
                raise ConfigError(f"{name} 第 {number} 行: 数据列没有表头")
            result.append(Row(name, number, {key: grid.get((number, col), "")
                                            for col, key in headers.items()}))
        return result


def text(value: str) -> str:
    return value


def boolean(value: str) -> bool:
    if value.lower() in {"true", "1"}:
        return True
    if value.lower() in {"false", "0"}:
        return False
    raise ConfigError("必须为 true/false 或 1/0")


def integer(low: int, high: int) -> Callable[[str], int]:
    def parse(value: str) -> int:
        try:
            number = Decimal(value)
            if not number.is_finite() or number != number.to_integral_value() or not low <= number <= high:
                raise ConfigError(f"必须为 {low}..{high} 的整数")
            return int(number)
        except InvalidOperation as error:
            raise ConfigError("必须为整数") from error
    return parse


def ip(value: str) -> str:
    try:
        ipaddress.ip_address(value)
    except ValueError as error:
        raise ConfigError("必须为 IPv4/IPv6 地址") from error
    return value


U64 = integer(0, 2**64 - 1)
PORT = integer(1, 65535)
FEATURES = {
    "HTTP": ("http", {"ip": ip, "port": PORT}),
    "MOD": ("mod", {"path": text}),
    "MODBUS_SERVER": ("modbus_server", {"host": ip, "port": PORT, "conf_path": text}),
    "IEC104_SERVER": ("iec104_server", {
        "host": ip, "port": PORT, "conf_path": text,
        "max_connections": integer(0, 2**31 - 1), "multi_master": boolean,
        "select_timeout_ms": integer(1, 2**64 - 1), "require_select": boolean,
    }),
    "CONTROL": ("control", {"conf_path": text}),
}
# Column name -> JSON key and parser. Empty optional cells are omitted, never converted to null.
DEVICE_FIELDS = {
    "type": ("type", text), "desc": ("desc", text),
    "comType": ("com_type", text), "registerFile": ("register_file", text),
    "interval": ("interval", U64), "timeout": ("timeout", integer(1, 2**64 - 1)),
    "requestInterval": ("request_interval", U64), "maxGap": ("max_gap", integer(0, 65535)),
    "ip": ("ip", ip), "port": ("port", PORT), "slave": ("slave", integer(0, 255)),
    "serialTty": ("serial_tty", text), "baudRate": ("baud_rate", integer(1, 2**32 - 1)),
    "dataBits": ("data_bits", integer(5, 8)), "parity": ("parity", text),
    "stopBits": ("stop_bits", integer(1, 2)), "interface": ("interface", text),
    "meterAddress": ("meter_address", text),
}
PROTOCOL_REQUIRED = {
    "ModbusTCP": {"ip", "port", "slave", "interval", "timeout"},
    "ModbusRTU": {"serial_tty", "baud_rate", "data_bits", "parity", "stop_bits", "interval", "timeout", "slave"},
    "CAN": {"interface", "interval", "timeout"},
    "IEC104": {"ip", "port", "interval", "timeout"},
    "IEC61850": {"ip", "port", "interval", "timeout"},
    "DLT645": {"serial_tty"}, "GPIO": set(),
}


def converted(row: Row, field: str, parser: Callable):
    try:
        return parser(row.text(field))
    except ConfigError as error:
        row.fail(f"{field}: {error}")


def parse_project(rows: list[Row]) -> dict:
    result = {}
    for row in rows:
        key = row.text("key")
        if not key and not row.text("value"):
            continue
        if key not in {"product_type", "project"}:
            row.fail(f"未知项目字段 {key!r}")
        if key in result:
            row.fail(f"重复项目字段 {key}")
        result[key] = row.text("value")  # Numeric-looking project names remain strings.
    return result


def parse_program(rows: list[Row]) -> dict:
    result = {}
    for row in rows:
        feature = row.text("feature")
        if not any(row.text(k) for k in ("feature", "param", "value", "enable")):
            continue
        if feature not in FEATURES:
            row.fail(f"不支持的功能 {feature!r}")
        key, fields = FEATURES[feature]
        entry = result.setdefault(key, {})
        if row.text("enable"):
            enabled = converted(row, "enable", boolean)
            if "enable" in entry and entry["enable"] != enabled:
                row.fail(f"{feature} 的 enable 不一致")
            entry["enable"] = enabled
        param = row.text("param")
        if not param:
            if row.text("value"):
                row.fail("value 缺少对应 param")
            continue
        if param not in fields:
            row.fail(f"{feature} 不支持参数 {param!r}")
        if param in entry:
            row.fail(f"{feature} 参数 {param} 重复")
        # Blank conf_path is valid for a disabled server, and must stay a string.
        entry[param] = converted(row, "value", fields[param])
    for key, entry in result.items():
        if "enable" not in entry:
            raise ConfigError(f"program: {key} 缺少 enable")
        if entry["enable"]:
            field = "path" if key == "mod" else "conf_path" if key.endswith("_server") else None
            if field and not entry.get(field):
                raise ConfigError(f"program: 启用 {key} 时 {field} 不能为空")
    return result


def indexed(rows: list[Row]) -> dict[str, Row]:
    result = {}
    for row in rows:
        if not any(row.text(k) for k in row.values if k not in {"no", "备注"}):
            continue
        ident = row.text("id")
        if not ident:
            row.fail("id 不能为空")
        if ident in result:
            row.fail(f"id {ident!r} 重复")
        result[ident] = row
    return result


def parse_devices(device_rows: list[Row], config_rows: list[Row]) -> dict:
    devices, configs = indexed(device_rows), indexed(config_rows)
    if devices.keys() != configs.keys():
        raise ConfigError(f"设备关联不匹配: 缺少 config={sorted(devices.keys() - configs.keys())}; "
                          f"缺少 devices={sorted(configs.keys() - devices.keys())}")
    result = {}
    for ident, row in devices.items():
        config_row = configs[ident]
        config = {key: converted(config_row, column, parser)
                  for column, (key, parser) in DEVICE_FIELDS.items() if config_row.text(column)}
        protocol = config.get("com_type")
        if protocol not in PROTOCOL_REQUIRED:
            config_row.fail(f"无效 comType {protocol!r}")
        missing = ({"register_file"} | PROTOCOL_REQUIRED[protocol]) - config.keys()
        if missing:
            config_row.fail(f"{protocol} 缺少参数 {sorted(missing)}")
        if protocol in {"ModbusTCP", "ModbusRTU", "CAN"} and config["interval"] == 0:
            config_row.fail("interval 必须大于 0")
        if "parity" in config and config["parity"] not in {"N", "E", "O"}:
            config_row.fail("parity 必须为 N/E/O")
        if "meter_address" in config and not re.fullmatch(r"[0-9]{1,12}", config["meter_address"]):
            config_row.fail("meterAddress 必须为 1..12 位十进制数字")
        if row.text("type") and config.get("type") and row.text("type") != config["type"]:
            config_row.fail(f"type 与 devices 中的 {ident} 不一致")
        result[ident] = {"id": ident, "type": row.text("type"), "desc": row.text("desc"), "config": config}
    return result


def export_workbook(source: Path) -> dict:
    with ZipFile(source) as archive:
        workbook = Workbook(archive)
        project = parse_project(workbook.rows("project", {"key", "value"}, {"key", "value", "备注"}))
        project["program"] = parse_program(workbook.rows(
            "program", {"feature", "param", "value", "enable"},
            {"feature", "param", "value", "enable", "param_desc", "extra", "备注"}))
        project["devices"] = parse_devices(
            workbook.rows("devices", {"id", "type", "desc"}, {"no", "id", "type", "desc", "备注"}),
            workbook.rows("config", {"id", "comType", "registerFile"}, set(DEVICE_FIELDS) | {"no", "id", "备注"}))
        return project


def write_config(target: Path, project: dict) -> None:
    payload = json.dumps(project, ensure_ascii=False, indent=2, allow_nan=False) + "\n"
    target.parent.mkdir(parents=True, exist_ok=True)
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=target.parent,
                                         prefix=f".{target.name}.", suffix=".tmp", delete=False) as handle:
            temporary = Path(handle.name)
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, target)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, nargs="?", default=DEFAULT_SOURCE)
    parser.add_argument("target", type=Path, nargs="?", help="默认输出到源工作簿同目录的 config.json")
    args = parser.parse_args(argv)
    target = args.target or args.source.with_name("config.json")
    try:
        if args.source.resolve() == target.resolve():
            raise ConfigError("输出路径不能覆盖源工作簿")
        project = export_workbook(args.source)
        write_config(target, project)
    except (ConfigError, OSError, BadZipFile, ET.ParseError, KeyError, IndexError, ValueError) as error:
        print(f"导出失败: {error}", file=sys.stderr)
        return 1
    print(target)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
