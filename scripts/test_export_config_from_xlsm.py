"""export_config_from_xlsm.py 的 采集配置导出测试。运行：python3 -I scripts/test_export_config_from_xlsm.py"""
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


class ProgramTest(unittest.TestCase):
    def test_collection_config_export(self):
        program = export(workbook([
            ["HTTP", "port", "9091", "true"],
            ["MOD", "path", "lua_scripts", "true"],
        ]))["program"]
        self.assertEqual(program["http"], {"enable": True, "port": 9091})
        self.assertEqual(program["mod"], {"enable": True, "path": "lua_scripts"})

    def test_retired_control_config_rejected(self):
        for name in ("EMU", "COORDINATOR", "EG25_GL", "MQTT"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "不支持"):
                export(workbook([[name, "", "", "true"]]))

    def test_nested_parameters(self):
        self.assertEqual(exp.parse_program_sheet([
            {"feature": "HTTP", "param": "options.timeout", "value": "10"}
        ]), {"http": {"options": {"timeout": 10}}})


if __name__ == "__main__":
    unittest.main()
