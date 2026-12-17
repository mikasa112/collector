"""export_config_from_xlsm.py 的 EMU 配置与协调控制成员表测试。运行：python3 -I -m unittest scripts/test_export_config_from_xlsm.py"""
import json
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from xml.sax.saxutils import escape

sys.path.insert(0, str(Path(__file__).resolve().parent))
import export_config_from_xlsm as exp  # noqa: E402

COLS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"


def sheet_xml(rows):
    def cell(r, c, v):
        ref = f"{COLS[c]}{r}"
        return f'<c r="{ref}" t="inlineStr"><is><t>{escape(str(v))}</t></is></c>'

    body = "".join(
        f'<row r="{ri + 1}">' + "".join(cell(ri + 1, ci, v) for ci, v in enumerate(r)) + "</row>"
        for ri, r in enumerate(rows)
    )
    return (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
        f"<sheetData>{body}</sheetData></worksheet>"
    )


def write_workbook(path, sheets):
    names = list(sheets)
    wb = "".join(
        f'<sheet name="{n}" sheetId="{i + 1}" r:id="rId{i + 1}"/>' for i, n in enumerate(names)
    )
    rels = "".join(
        f'<Relationship Id="rId{i + 1}" Type="x" Target="worksheets/sheet{i + 1}.xml"/>'
        for i in range(len(names))
    )
    with zipfile.ZipFile(path, "w") as z:
        z.writestr(
            "xl/workbook.xml",
            '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" '
            'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">'
            f"<sheets>{wb}</sheets></workbook>",
        )
        z.writestr(
            "xl/_rels/workbook.xml.rels",
            f'<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>',
        )
        for i, n in enumerate(names):
            z.writestr(f"xl/worksheets/sheet{i + 1}.xml", sheet_xml(sheets[n]))


class GridModeMappingTests(unittest.TestCase):
    def test_optional_grid_mapping_and_default_device(self):
        row = dict(dev="pcs1", rated_kva="100", p_set="1", q_set="2", p_actual="3", q_actual="4")
        self.assertNotIn("grid_mode", exp.parse_coordinator_members([row])[0])
        row["grid_mode_point"] = "17"
        self.assertEqual(exp.parse_coordinator_members([row])[0]["grid_mode"], {"dev": "pcs1", "point": 17})
        row["grid_mode_dev"] = "ctrl1"
        self.assertEqual(exp.parse_coordinator_members([row])[0]["grid_mode"]["dev"], "ctrl1")
        row["grid_mode_point"] = ""
        with self.assertRaises(ValueError):
            exp.parse_coordinator_members([row])


HEADER = ["dev", "rated_kva", "p_set", "q_set", "p_actual", "q_actual",
          "p_max_charge", "p_max_discharge", "q_upper", "q_lower", "enable"]


def row(dev, **kw):
    base = dict(rated_kva="500", p_set="1", q_set="2", p_actual="3", q_actual="4",
                p_max_charge="5", p_max_discharge="6", q_upper="7", q_lower="8", enable="")
    base.update(kw)
    return [dev] + [base[h] for h in HEADER[1:]]


def rows(d):
    return [dict(zip(HEADER, r)) for r in d]


def export(sheets):
    with tempfile.TemporaryDirectory() as tmp:
        src, out = Path(tmp) / "c.xlsx", Path(tmp) / "config.json"
        write_workbook(src, sheets)
        old = sys.argv
        sys.argv = ["x", str(src), str(out)]
        try:
            exp.main()
        finally:
            sys.argv = old
        return json.loads(out.read_text(encoding="utf-8"))


def workbook(program_rows, **extra):
    return {
        "project": [["key", "value"], ["project", "t"]],
        "program": [["feature", "param", "value", "enable"], *program_rows],
        "devices": [["id", "type", "desc"]],
        "config": [["id", "type"]],
        **extra,
    }


ENABLED = [
    ["EMU", "", "", "1"],
    ["EMU", "strategies.coordinator", "1", ""],
    ["EMU", "coordinator.positive_is_discharge", "1", ""],
    ["EMU", "coordinator.tick_ms", "500", ""],
]


class MembersTest(unittest.TestCase):
    def test_parse_members(self):
        got = exp.parse_coordinator_members(rows([row("ctrl_a"), row("ctrl_b", rated_kva="250.5", p_set="9.0")]))
        self.assertEqual(got[0], {"dev": "ctrl_a", "rated_kva": 500.0, "p_set": 1, "q_set": 2,
                                  "p_actual": 3, "q_actual": 4, "p_max_charge": 5,
                                  "p_max_discharge": 6, "q_upper": 7, "q_lower": 8})
        self.assertEqual((got[1]["rated_kva"], got[1]["p_set"]), (250.5, 9))
        self.assertIsInstance(got[1]["p_set"], int)

    def test_optional_pairs(self):
        got = exp.parse_coordinator_members(rows([row("a", q_upper="", q_lower="", p_max_charge="", p_max_discharge="")]))
        for k in ("q_upper", "q_lower", "p_max_charge", "p_max_discharge", "soc", "fault", "rated_kw"):
            self.assertNotIn(k, got[0])

    def test_pcs_columns(self):
        got = exp.parse_coordinator_members([
            {**dict(zip(HEADER, row("pcs1"))), "rated_kw": "400", "comm_point": "65535",
             "fault_point": "20", "soc_dev": "bcu1", "soc_point": "32",
             "p_set_positive_is_discharge": "0", "p_actual_positive_is_discharge": "true"},
            {**dict(zip(HEADER, row("pcs2"))), "fault_dev": "pcs2_bms", "fault_point": "7"},
        ])
        self.assertEqual(got[0]["rated_kw"], 400.0)
        self.assertEqual(got[0]["comm_point"], 65535)
        self.assertEqual(got[0]["fault"], {"dev": "pcs1", "point": 20})
        self.assertEqual(got[0]["soc"], {"dev": "bcu1", "point": 32})
        self.assertIs(got[0]["p_set_positive_is_discharge"], False)
        self.assertIs(got[0]["p_actual_positive_is_discharge"], True)
        self.assertEqual(got[1]["fault"], {"dev": "pcs2_bms", "point": 7})

    def test_disabled_row_skipped(self):
        got = exp.parse_coordinator_members(rows([row("a"), row("b", enable="0")]))
        self.assertEqual([m["dev"] for m in got], ["a"])

    def test_errors(self):
        for bad, text in [
            (row("a", p_set=""), "p_set 不能为空"),
            (row("a", p_set="x"), "不是数字"),
            (row("a", p_set="1.5"), "非负整数"),
            (row("a", q_lower="-1"), "非负整数"),
            (row("a", p_max_charge=""), "同时填或同时留空"),
            (row("a", q_lower=""), "同时填或同时留空"),
            (row("a", rated_kva="0"), "大于 0"),
        ]:
            with self.assertRaisesRegex(ValueError, text):
                exp.parse_coordinator_members(rows([bad]))
        base = dict(zip(HEADER, row("a")))
        for extra, text in [
            ({"soc_point": "32"}, "soc_dev 与 soc_point"),
            ({"soc_dev": "bcu"}, "soc_dev 与 soc_point"),
            ({"fault_dev": "x"}, "fault_point"),
            ({"rated_kw": "0"}, "大于 0"),
            ({"p_set_positive_is_discharge": "maybe"}, "只能填"),
        ]:
            with self.assertRaisesRegex(ValueError, text):
                exp.parse_coordinator_members([{**base, **extra}])
        with self.assertRaisesRegex(ValueError, "重复"):
            exp.parse_coordinator_members(rows([row("a"), row("a")]))


class ProgramTest(unittest.TestCase):
    def test_dotted_params_and_strategies(self):
        got = export(workbook([
            ["EMU", "", "", "true"],
            ["EMU", "strategies.tms", "1", ""],
            ["EMU", "strategies.soc_protect", "false", ""],
            ["HTTP", "port", "9091", "1"],
        ]))["program"]
        self.assertEqual(got["emu"]["strategies"], {"tms": True, "soc_protect": False})
        self.assertEqual(got["http"], {"enable": True, "port": 9091})

    def test_unknown_strategy_rejected(self):
        with self.assertRaisesRegex(ValueError, "未知开关"):
            export(workbook([["EMU", "strategies.multi_pcs", "1", "1"]]))

    def test_end_to_end_coordinator(self):
        got = export(workbook(ENABLED, **{"协调控制器成员": [HEADER, row("ctrl_a"), row("ctrl_b")]}))
        program = got["program"]
        self.assertNotIn("coordinator", program)
        co = program["emu"]["coordinator"]
        self.assertIs(program["emu"]["strategies"]["coordinator"], True)
        self.assertEqual(co["tick_ms"], 500)
        self.assertIs(co["positive_is_discharge"], True)
        self.assertEqual([m["dev"] for m in co["members"]], ["ctrl_a", "ctrl_b"])

    def test_enabled_requires_members_and_sign(self):
        with self.assertRaisesRegex(ValueError, "coordinator_members"):
            export(workbook(ENABLED))
        no_sign = [r for r in ENABLED if "positive_is_discharge" not in r[1]]
        with self.assertRaisesRegex(ValueError, "positive_is_discharge"):
            export(workbook(no_sign, coordinator_members=[HEADER, row("a")]))
        bad = [r if "positive_is_discharge" not in r[1] else [*r[:2], "maybe", ""] for r in ENABLED]
        with self.assertRaisesRegex(ValueError, "只能填"):
            export(workbook(bad, coordinator_members=[HEADER, row("a")]))

    def test_disabled_coordinator_needs_nothing(self):
        got = export(workbook([["EMU", "strategies.coordinator", "0", "1"]]))["program"]
        self.assertIs(got["emu"]["strategies"]["coordinator"], False)

    def test_members_text_in_program_sheet(self):
        rows_ = ENABLED + [["EMU", "coordinator.members", "{\"dev\": \"x\"}", ""]]
        with self.assertRaisesRegex(ValueError, "coordinator_members"):
            export(workbook(rows_))
        got = export(workbook(rows_, coordinator_members=[HEADER, row("ctrl_a")]))
        self.assertEqual([m["dev"] for m in got["program"]["emu"]["coordinator"]["members"]], ["ctrl_a"])

    def test_legacy_coordinator_rows_are_migrated(self):
        got = export(workbook(
            [
                ["EMU", "", "", "1"],
                ["COORDINATOR", "", "", "1"],
                ["COORDINATOR", "id", "agc", ""],
                ["COORDINATOR", "p_deadband", "1.5", ""],
                ["COORDINATOR", "positive_is_discharge", "0", ""],
            ],
            coordinator_members=[HEADER, row("ctrl_a")],
        ))["program"]
        self.assertNotIn("coordinator", got)
        self.assertIs(got["emu"]["strategies"]["coordinator"], True)
        co = got["emu"]["coordinator"]
        self.assertNotIn("id", co)
        self.assertEqual(co["p_deadband"], 1.5)
        self.assertIs(co["positive_is_discharge"], False)

    def test_legacy_and_new_rows_together_rejected(self):
        with self.assertRaisesRegex(ValueError, "同时有 COORDINATOR"):
            export(workbook(ENABLED + [["COORDINATOR", "", "", "1"]], coordinator_members=[HEADER, row("a")]))

    def test_no_coordinator_leaves_config_untouched(self):
        got = export(workbook([["EMU", "", "", "0"]]))["program"]
        self.assertNotIn("coordinator", got)
        self.assertNotIn("coordinator", got["emu"])


if __name__ == "__main__":
    unittest.main()
