#!/usr/bin/env python3
from __future__ import annotations

import json
import re
import sys
import zipfile
from pathlib import Path
from typing import Any
from xml.etree import ElementTree as ET

NS = {
    "m": "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    "r": "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
}


def main() -> int:
    source = (
        Path(sys.argv[1]) if len(sys.argv) > 1 else Path("config/鸿合_配置_v2.0.xlsx")
    )
    target = Path(sys.argv[2]) if len(sys.argv) > 2 else source.with_name("config.json")

    workbook = XlsmWorkbook(source)
    project = parse_project_sheet(workbook.sheet_rows("project"))
    project["program"] = parse_program_sheet(workbook.sheet_rows("program"))
    migrate_legacy_coordinator(project["program"])
    emu = project["program"].get("emu")
    members = parse_coordinator_members(
        find_optional_sheet_rows(workbook, COORDINATOR_MEMBER_SHEETS)
    )
    coordinator = (emu or {}).get("coordinator")
    if isinstance(coordinator, dict) and "members" in coordinator:
        # program 表里只能写标量；members 是对象数组，写成单元格文本会变成字符串，采集器解析 config.json 会失败
        if not members:
            raise ValueError(
                "program 表的 coordinator.members 不能直接填写，请新增 coordinator_members 表，"
                "一行一台成员（列见 collector-engine/EMU点位.md 的“协调控制”一节），"
                "并删除 program 表里的 members 行"
            )
        print(
            "警告: 忽略 program 表里的 coordinator.members，改用 coordinator_members 表",
            file=sys.stderr,
        )
    if members:
        emu = project["program"].setdefault("emu", {})
        emu.setdefault("coordinator", {})["members"] = members
    normalize_emu_strategies(emu)
    normalize_coordinator(emu)
    devices = parse_devices(
        workbook.sheet_rows("devices"),
        workbook.sheet_rows("config"),
    )
    project["devices"] = devices

    mqtt_rows = find_optional_sheet_rows(
        workbook,
        ["mqtt_routes", "mqttRules", "MQTT推送规则"],
    )
    mqtt_routes = parse_mqtt_routes(mqtt_rows)
    if mqtt_routes:
        project["mqtt_routes"] = mqtt_routes

    target.write_text(
        json.dumps(project, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(target)
    return 0


class XlsmWorkbook:
    def __init__(self, path: Path) -> None:
        self.path = path
        self.archive = zipfile.ZipFile(path)
        self.shared_strings = self._load_shared_strings()
        self.sheet_targets = self._load_sheet_targets()

    def _load_shared_strings(self) -> list[str]:
        if "xl/sharedStrings.xml" not in self.archive.namelist():
            return []
        root = ET.fromstring(self.archive.read("xl/sharedStrings.xml"))
        strings: list[str] = []
        for item in root.findall("m:si", NS):
            strings.append(
                "".join(node.text or "" for node in item.iterfind(".//m:t", NS))
            )
        return strings

    def _load_sheet_targets(self) -> dict[str, str]:
        workbook_root = ET.fromstring(self.archive.read("xl/workbook.xml"))
        rel_root = ET.fromstring(self.archive.read("xl/_rels/workbook.xml.rels"))
        rel_map = {rel.attrib["Id"]: rel.attrib["Target"] for rel in rel_root}
        targets: dict[str, str] = {}
        sheets = workbook_root.find("m:sheets", NS)
        if sheets is None:
            return targets
        for sheet in sheets:
            name = sheet.attrib["name"]
            rel_id = sheet.attrib[
                "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id"
            ]
            targets[name] = "xl/" + rel_map[rel_id]
        return targets

    def sheet_rows(self, name: str) -> list[dict[str, str]]:
        target = self.sheet_targets.get(name)
        if target is None:
            raise KeyError(f"missing worksheet: {name}")
        root = ET.fromstring(self.archive.read(target))
        sheet_data = root.find("m:sheetData", NS)
        if sheet_data is None:
            return []

        # 单元格值先按 (行号, 列号) 存入网格，再用合并单元格信息把
        # 只写在左上角单元格的值回填到同一合并区域的其它单元格。
        grid: dict[tuple[int, int], str] = {}
        max_col = 0
        for row in sheet_data.findall("m:row", NS):
            row_num = int(row.attrib.get("r", "1"))
            for cell in row.findall("m:c", NS):
                ref = cell.attrib.get("r", f"A{row_num}")
                col = column_index(ref)
                grid[(row_num, col)] = self._cell_value(cell)
                max_col = max(max_col, col)

        for min_col, min_row, max_col_m, max_row_m in self._load_merges(root):
            anchor = grid.get((min_row, min_col), "")
            for r in range(min_row, max_row_m + 1):
                for c in range(min_col, max_col_m + 1):
                    if (r, c) != (min_row, min_col):
                        grid[(r, c)] = anchor

        raw_rows: list[list[str]] = []
        for row_num in sorted({r for r, _ in grid}):
            values = [grid.get((row_num, c), "") for c in range(1, max_col + 1)]
            if any(cell.strip() for cell in values):
                raw_rows.append(values)

        if not raw_rows:
            return []

        headers = [cell.strip() for cell in raw_rows[0]]
        objects: list[dict[str, str]] = []
        for row in raw_rows[1:]:
            item: dict[str, str] = {}
            for idx, header in enumerate(headers):
                if header:
                    item[header] = row[idx] if idx < len(row) else ""
            objects.append(item)
        return objects

    def _load_merges(self, root: ET.Element) -> list[tuple[int, int, int, int]]:
        merge_cells = root.find("m:mergeCells", NS)
        if merge_cells is None:
            return []
        merges: list[tuple[int, int, int, int]] = []
        for merge in merge_cells.findall("m:mergeCell", NS):
            start_ref, end_ref = merge.attrib["ref"].split(":")
            merges.append(
                (
                    column_index(start_ref),
                    row_index(start_ref),
                    column_index(end_ref),
                    row_index(end_ref),
                )
            )
        return merges

    def _cell_value(self, cell: ET.Element) -> str:
        cell_type = cell.attrib.get("t")
        if cell_type == "inlineStr":
            return "".join(node.text or "" for node in cell.iterfind(".//m:t", NS))

        value = cell.find("m:v", NS)
        if value is None or value.text is None:
            return ""

        text = value.text
        if cell_type == "s":
            return self.shared_strings[int(text)]
        if cell_type == "b":
            return "true" if text == "1" else "false"
        return text


def parse_project_sheet(rows: list[dict[str, str]]) -> dict[str, Any]:
    project: dict[str, Any] = {}
    for row in rows:
        key = row.get("key", "").strip()
        if key:
            project[key] = normalize_scalar(row.get("value", ""))
    return project


def parse_devices(
    device_rows: list[dict[str, str]],
    config_rows: list[dict[str, str]],
) -> dict[str, dict[str, Any]]:
    config_by_id = {
        row["id"].strip(): build_device_config(row)
        for row in config_rows
        if row.get("id", "").strip()
    }

    devices: dict[str, dict[str, Any]] = {}
    for row in device_rows:
        dev_id = row.get("id", "").strip()
        if not dev_id:
            continue
        devices[dev_id] = {
            "id": dev_id,
            "type": empty_to_none(row.get("type", "")),
            "desc": empty_to_none(row.get("desc", "")),
            "config": config_by_id.get(dev_id, {}),
        }
    return devices


def build_device_config(row: dict[str, str]) -> dict[str, Any]:
    field_map = {
        "type": "type",
        "comType": "com_type",
        "registerFile": "register_file",
        "interval": "interval",
        "timeout": "timeout",
        "ip": "ip",
        "port": "port",
        "slave": "slave",
        "serialTty": "serial_tty",
        "baudRate": "baud_rate",
        "dataBits": "data_bits",
        "parity": "parity",
        "stopBits": "stop_bits",
        "interface": "interface",
        "desc": "desc",
        "requestInterval": "request_interval",
        "maxGap": "max_gap",
    }
    return {
        out_key: normalize_scalar(row.get(src_key, ""))
        for src_key, out_key in field_map.items()
        if src_key in row
    }


def parse_program_sheet(rows: list[dict[str, str]]) -> dict[str, Any]:
    features: dict[str, dict[str, Any]] = {}
    order: list[str] = []

    for row in rows:
        feature = row.get("feature", "").strip()
        if not feature:
            continue
        key = sanitize_identifier(feature)
        if key not in features:
            features[key] = {}
            order.append(key)
        entry = features[key]

        enable = row.get("enable", "").strip()
        if enable:
            entry["enable"] = normalize_scalar(enable)

        param = row.get("param", "").strip()
        if param:
            set_nested(entry, param, normalize_scalar(row.get("value", "")))

    return {key: features[key] for key in order}


def set_nested(entry: dict[str, Any], param: str, value: Any) -> None:
    """param 支持点号表示嵌套，如 `strategies.tms` -> {"strategies": {"tms": ...}}；
    不含点号的参数行为与之前完全一致。"""
    parts = [p.strip() for p in param.split(".")]
    if not all(parts):
        raise ValueError(f"program 表的 param 格式错误: {param!r}")
    node = entry
    for part in parts[:-1]:
        child = node.setdefault(part, {})
        if not isinstance(child, dict):
            raise ValueError(f"program 表的 param {param!r} 与已有标量 {part!r} 冲突")
        node = child
    node[parts[-1]] = value


EMU_STRATEGY_KEYS = [
    "soc_protect",
    "tms",
    "planned_curve",
    "taos_writer",
    "power_guard",
    "coordinator",
]


def parse_bool(value: Any, where: str) -> bool:
    """Excel 里常填 1/0，这里和 true/false 一并接受，其他取值直接报错。"""
    if isinstance(value, bool):
        return value
    if isinstance(value, int) and value in (0, 1):
        return bool(value)
    if isinstance(value, str) and value.strip().lower() in ("1", "true"):
        return True
    if isinstance(value, str) and value.strip().lower() in ("0", "false"):
        return False
    raise ValueError(f"{where} 只能填 true/false(或 1/0)，当前: {value!r}")


def migrate_legacy_coordinator(program: dict[str, Any]) -> None:
    """协调控制已并入 EMU：旧表格 program 表里的 `COORDINATOR` 行搬到 `emu.coordinator`，
    它的 enable 列搬到 `emu.strategies.coordinator`；`id` 已不再使用（点位统一在 emu 设备上），
    丢弃并提示。表格里如果同时写了新旧两种，直接报错，避免两边各写一半。"""
    legacy = program.pop("coordinator", None)
    if legacy is None:
        return
    emu = program.setdefault("emu", {})
    if "coordinator" in emu or "coordinator" in emu.get("strategies", {}):
        raise ValueError(
            "program 表同时有 COORDINATOR 行和 EMU 下的 coordinator 参数，"
            "请只保留 EMU 下的写法（EMU / strategies.coordinator、coordinator.xxx）"
        )
    print(
        "警告: program 表的 COORDINATOR 行已过时，已迁移到 EMU 下；"
        "建议改为 EMU 行的 strategies.coordinator 与 coordinator.xxx 参数",
        file=sys.stderr,
    )
    if "enable" in legacy:
        emu.setdefault("strategies", {})["coordinator"] = legacy.pop("enable")
    if legacy.pop("id", None) is not None:
        print(
            "警告: coordinator.id 已不再使用，协调控制的点位统一在 emu 设备上（点位 18~32），"
            "北向点表的 source 要改成 emu",
            file=sys.stderr,
        )
    emu["coordinator"] = legacy


def normalize_emu_strategies(emu: dict[str, Any] | None) -> None:
    """EMU 可选策略开关转成布尔；缺省的不写入，由采集器按默认值（全部关闭）处理。"""
    if emu is None:
        return
    strategies = emu.get("strategies")
    if strategies is None:
        return
    unknown = set(strategies) - set(EMU_STRATEGY_KEYS)
    if unknown:
        raise ValueError(
            f"emu.strategies 含未知开关 {sorted(unknown)}，可用: {EMU_STRATEGY_KEYS}"
        )
    for key in list(strategies):
        strategies[key] = parse_bool(strategies[key], f"emu.strategies.{key}")


def normalize_coordinator(emu: dict[str, Any] | None) -> None:
    """positive_is_discharge 转成布尔；开启协调控制时必须有成员、必须明确填写符号约定
    （充放电方向填反是安全问题，不给默认值），否则采集器启动时也会直接拒绝。"""
    if emu is None:
        return
    coordinator = emu.get("coordinator")
    enabled = emu.get("strategies", {}).get("coordinator", False)
    if coordinator is not None:
        value = coordinator.get("positive_is_discharge")
        if value is not None:
            coordinator["positive_is_discharge"] = parse_bool(
                value, "emu.coordinator.positive_is_discharge"
            )
    if not enabled:
        return
    if not (coordinator or {}).get("members"):
        raise ValueError(
            "emu.strategies.coordinator 已开启，请新增 coordinator_members 表，一行一台成员"
        )
    if coordinator.get("positive_is_discharge") is None:
        raise ValueError(
            "开启协调控制时必须在 program 表 EMU 下填写 coordinator.positive_is_discharge："
            "true=正放负充，false=正充负放（要与北向上级约定的方向一致）"
        )


def _int_cell(row: dict[str, str], name: str, where: str, required: bool) -> int | None:
    text = row.get(name, "").strip()
    if not text:
        if required:
            raise ValueError(f"{where}: 列 {name} 不能为空")
        return None
    try:
        number = float(text)
    except ValueError:
        raise ValueError(f"{where}: 列 {name} 不是数字: {text!r}") from None
    if number != int(number) or number < 0:
        raise ValueError(f"{where}: 列 {name} 必须是非负整数: {text!r}")
    return int(number)


def _positive_cell(row: dict[str, str], name: str, where: str, required: bool) -> float | None:
    text = row.get(name, "").strip()
    if not text:
        if required:
            raise ValueError(f"{where}: 列 {name} 不能为空")
        return None
    try:
        number = float(text)
    except ValueError:
        raise ValueError(f"{where}: 列 {name} 不是数字: {text!r}") from None
    if not number > 0:
        raise ValueError(f"{where}: 列 {name} 必须大于 0: {text!r}")
    return number


COORDINATOR_MEMBER_SHEETS = ["coordinator_members", "协调控制器成员", "协调控制成员"]

# 必填的点位列，列名即 program.emu.coordinator.members[] 的字段名
COORDINATOR_MEMBER_POINTS = ["p_set", "q_set", "p_actual", "q_actual"]
# 成对的选填点位列：必须同时填或同时留空
COORDINATOR_MEMBER_PAIRS = [("p_max_charge", "p_max_discharge"), ("q_upper", "q_lower")]
COORDINATOR_MEMBER_SIGNS = ["p_set_positive_is_discharge", "p_actual_positive_is_discharge"]


def parse_coordinator_members(rows: list[dict[str, str]]) -> list[dict[str, Any]]:
    """协调控制成员：一行一台（下级控制器或一台 PCS），enable 为 0/false 的行跳过，
    缺列或格式错误直接报错。

    必填：dev、rated_kva、p_set、q_set、p_actual、q_actual。
    选填：rated_kw（有功容量与权重，默认取 rated_kva）；
      p_max_charge/p_max_discharge、q_upper/q_lower（各自成对）；
      comm_point（通信状态点，默认 65535）；
      fault_point/fault_dev（故障点，fault_dev 留空表示取自该成员自己）；
      soc_point/soc_dev（SOC 点，不填则该成员不参与 SOC 许可与加权；填了 soc_point 必须填 soc_dev，
        SOC 可能来自 BCU 也可能来自 PCS，不替你默认）；
      p_set_positive_is_discharge/p_actual_positive_is_discharge（成员点位口径，默认沿用协调控制的约定）。"""
    members: list[dict[str, Any]] = []
    for row in rows:
        if not is_enabled(row):
            continue
        dev = row.get("dev", "").strip()
        where = f"coordinator_members dev={dev or '?'}"
        if not dev:
            raise ValueError(f"{where}: 列 dev 不能为空")
        member: dict[str, Any] = {
            "dev": dev,
            "rated_kva": _positive_cell(row, "rated_kva", where, True),
        }
        rated_kw = _positive_cell(row, "rated_kw", where, False)
        if rated_kw is not None:
            member["rated_kw"] = rated_kw
        for name in COORDINATOR_MEMBER_POINTS:
            member[name] = _int_cell(row, name, where, True)
        for a, b in COORDINATOR_MEMBER_PAIRS:
            va, vb = _int_cell(row, a, where, False), _int_cell(row, b, where, False)
            if (va is None) != (vb is None):
                raise ValueError(f"{where}: {a} 与 {b} 必须同时填或同时留空")
            if va is not None:
                member[a], member[b] = va, vb
        comm = _int_cell(row, "comm_point", where, False)
        if comm is not None:
            member["comm_point"] = comm
        fault_point = _int_cell(row, "fault_point", where, False)
        fault_dev = row.get("fault_dev", "").strip()
        if fault_point is None and fault_dev:
            raise ValueError(f"{where}: 填了 fault_dev 就必须填 fault_point")
        if fault_point is not None:
            member["fault"] = {"dev": fault_dev or dev, "point": fault_point}
        soc_point = _int_cell(row, "soc_point", where, False)
        soc_dev = row.get("soc_dev", "").strip()
        if (soc_point is None) != (not soc_dev):
            raise ValueError(
                f"{where}: soc_dev 与 soc_point 必须同时填或同时留空"
                "（SOC 来自 BCU 就填 BCU 设备，来自 PCS 就填 PCS 设备）"
            )
        if soc_point is not None:
            member["soc"] = {"dev": soc_dev, "point": soc_point}
        grid_point = _int_cell(row, "grid_mode_point", where, False)
        grid_dev = row.get("grid_mode_dev", "").strip()
        if grid_point is None and grid_dev:
            raise ValueError(f"{where}: 填了 grid_mode_dev 就必须填 grid_mode_point")
        if grid_point is not None:
            member["grid_mode"] = {"dev": grid_dev or dev, "point": grid_point}
        for name in COORDINATOR_MEMBER_SIGNS:
            text = row.get(name, "").strip()
            if text:
                member[name] = parse_bool(text, f"{where}: 列 {name}")
        members.append(member)
    seen: set[str] = set()
    for member in members:
        if member["dev"] in seen:
            raise ValueError(f"coordinator_members: 设备 {member['dev']} 重复")
        seen.add(member["dev"])
    return members


def sanitize_identifier(text: str) -> str:
    return re.sub(r"[^0-9a-zA-Z]+", "_", text.strip()).strip("_").lower()


def find_optional_sheet_rows(
    workbook: XlsmWorkbook, names: list[str]
) -> list[dict[str, str]]:
    for name in names:
        if name in workbook.sheet_targets:
            return workbook.sheet_rows(name)
    return []


def parse_mqtt_routes(rows: list[dict[str, str]]) -> list[dict[str, Any]]:
    grouped: dict[str, dict[str, Any]] = {}
    order: list[str] = []

    for row in rows:
        if not is_enabled(row):
            continue

        route = build_mqtt_route_rule(row)
        if route is None:
            continue

        device_id = first_non_empty(row, ["device_id", "deviceId", "设备ID"])
        if not device_id:
            raise ValueError("mqtt route row requires device_id")

        group_key = f"deviceId:{device_id}"
        if group_key not in grouped:
            grouped[group_key] = {
                "device_id": device_id,
                "rules": [],
            }
            order.append(group_key)
        grouped[group_key]["rules"].append(route)

    return [grouped[key] for key in order]


def build_mqtt_route_rule(row: dict[str, str]) -> dict[str, Any] | None:
    topic = first_non_empty(row, ["topic", "topicTemplate", "Topic模板"])
    if not topic:
        return None

    return {
        "topic": topic,
        "point_ids": parse_int_list(
            first_non_empty(row, ["point_ids", "pointIds", "点号列表"])
        ),
    }


def normalize_scalar(value: str) -> Any:
    text = value.strip()
    if text == "":
        return None
    if text.lower() == "true":
        return True
    if text.lower() == "false":
        return False
    if re.fullmatch(r"-?\d+", text):
        return int(text)
    if re.fullmatch(r"-?\d+\.\d+", text):
        return float(text)
    return text


def empty_to_none(value: str) -> str | None:
    text = value.strip()
    return text or None


def first_non_empty(row: dict[str, str], keys: list[str]) -> str:
    for key in keys:
        value = row.get(key, "").strip()
        if value:
            return value
    return ""


def is_enabled(row: dict[str, str]) -> bool:
    value = first_non_empty(row, ["enable", "enabled", "启用"])
    if not value:
        return True
    return value.lower() not in {"0", "false", "no", "off"}


def parse_int_list(value: str) -> list[int]:
    if not value:
        return []
    result: list[int] = []
    for item in parse_str_list(value):
        result.append(int(item))
    return result


def parse_str_list(value: str) -> list[str]:
    if not value:
        return []
    return [part.strip() for part in value.split(",") if part.strip()]


def column_index(cell_ref: str) -> int:
    letters = re.match(r"[A-Z]+", cell_ref)
    if letters is None:
        return 1
    idx = 0
    for ch in letters.group(0):
        idx = idx * 26 + ord(ch) - ord("A") + 1
    return idx


def row_index(cell_ref: str) -> int:
    digits = re.search(r"\d+", cell_ref)
    return int(digits.group(0)) if digits else 1


if __name__ == "__main__":
    raise SystemExit(main())
