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
        src = Path(tmp) / "c.xlsx"
        write_workbook(src, sheets)
        return exp.export_workbook(src)


def workbook(program_rows=()):
    return {
        "project": [["key", "value"], ["project", "001"]],
        "program": [["feature", "param", "value", "enable"], *program_rows],
        "devices": [["id", "type", "desc"], ["001", "PCS", "测试"]],
        "config": [["id", "type", "comType", "registerFile", "ip", "port", "slave", "interval", "timeout"],
                   ["001", "PCS", "ModbusTCP", "pcs.xlsx", "127.0.0.1", "10000", "1", "2000", "2000"]],
    }


class WorkbookTest(unittest.TestCase):
    def test_actual_workbook(self):
        source = Path(__file__).resolve().parents[1] / "config/配置_开发机_测试.xlsx"
        data = exp.export_workbook(source)
        self.assertEqual(data["program"]["http"], {"enable": True, "ip": "0.0.0.0", "port": 9091})
        self.assertEqual(data["program"]["modbus_server"], {
            "enable": False, "host": "0.0.0.0", "port": 9092, "conf_path": ""})
        self.assertEqual(data["program"]["iec104_server"]["port"], 2404)
        self.assertEqual(data["devices"]["pcs"]["config"]["slave"], 1)
        self.assertNotIn("serial_tty", data["devices"]["pcs"]["config"])

    def test_types_and_disabled_server(self):
        data = export(workbook([["HTTP", "port", "9091.0", "1"],
                                ["MODBUS_SERVER", "conf_path", "", "0"]]))
        self.assertEqual(data["project"], "001")
        self.assertEqual(data["devices"]["001"]["id"], "001")
        self.assertEqual(data["program"]["http"]["port"], 9091)
        self.assertEqual(data["program"]["modbus_server"], {"enable": False, "conf_path": ""})

    def test_bad_program(self):
        cases = [
            [["HTTP", "port", "1.5", "true"]],
            [["HTTP", "port", "65536", "true"]],
            [["HTTP", "port", "0", "true"]],
            [["HTTP", "port", "9091", "yes"]],
            [["HTTP", "port", "9091", "true"], ["HTTP", "port", "9092", "true"]],
            [["HTTP", "port", "9091", "true"], ["HTTP", "ip", "0.0.0.0", "false"]],
            [["MODBUS_SERVER", "conf_path", "", "true"]],
            [["HTTP", "options.timeout", "10", "true"]],
        ]
        for name in ("EMU", "MQTT", "EG25_GL", "NORTH_MODBUS"):
            cases.append([[name, "", "", "true"]])
        for rows in cases:
            with self.subTest(rows=rows), self.assertRaises(exp.ConfigError):
                export(workbook(rows))

    def test_duplicate_and_unmatched_device(self):
        for sheet in ("devices", "config"):
            data = workbook()
            data[sheet].append(data[sheet][1][:])
            with self.subTest(sheet=sheet), self.assertRaisesRegex(exp.ConfigError, "重复"):
                export(data)
            data = workbook()
            data[sheet][1][0] = "other"
            with self.assertRaisesRegex(exp.ConfigError, "关联不匹配"):
                export(data)

    def test_device_validation(self):
        for column, value in [(1, "other"), (2, "unknown"), (3, ""), (4, "bad-ip"),
                              (5, "70000"), (6, "256"), (7, "0"), (8, "-1")]:
            data = workbook()
            data["config"][1][column] = value
            with self.subTest(column=column), self.assertRaises(exp.ConfigError):
                export(data)

    def test_invalid_input_does_not_replace_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            src, out = Path(tmp) / "c.xlsx", Path(tmp) / "config.json"
            write_workbook(src, workbook([["HTTP", "port", "oops", "true"]]))
            out.write_text("previous", encoding="utf-8")
            self.assertEqual(exp.main([str(src), str(out)]), 1)
            self.assertEqual(out.read_text(), "previous")
            original = src.read_bytes()
            self.assertEqual(exp.main([str(src), str(src)]), 1)
            self.assertEqual(src.read_bytes(), original)

    def test_ooxml_cell_types_merges_and_formula_rejection(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "c.xlsx"
            write_workbook(src, workbook([["HTTP", "ip", "127.0.0.1", "true"],
                                          ["", "port", "9091", ""]]))
            with zipfile.ZipFile(src) as z:
                files = {name: z.read(name) for name in z.namelist()}
            xml = files["xl/worksheets/sheet2.xml"].decode()
            xml = xml.replace('<c r="A2" t="inlineStr"><is><t>HTTP</t></is></c>', '<c r="A2" t="s"><v>0</v></c>')
            xml = xml.replace('<c r="D2" t="inlineStr"><is><t>true</t></is></c>', '<c r="D2" t="b"><v>1</v></c>')
            xml = xml.replace('<c r="C3" t="inlineStr"><is><t>9091</t></is></c>', '<c r="C3"><v>9091</v></c>')
            xml = xml.replace('</worksheet>', '<mergeCells><mergeCell ref="A2:A3"/><mergeCell ref="D2:D3"/></mergeCells></worksheet>')
            files["xl/sharedStrings.xml"] = b'<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>HTTP</t></si></sst>'
            files["xl/_rels/workbook.xml.rels"] = files["xl/_rels/workbook.xml.rels"].replace(b'Target="worksheets/', b'Target="/xl/worksheets/')
            for formula in (False, True):
                files["xl/worksheets/sheet2.xml"] = (xml.replace('<v>9091</v>', '<f>9000+91</f><v>9091</v>') if formula else xml).encode()
                with zipfile.ZipFile(src, "w") as z:
                    for name, content in files.items():
                        z.writestr(name, content)
                if formula:
                    with self.assertRaisesRegex(exp.ConfigError, "公式"):
                        exp.export_workbook(src)
                else:
                    self.assertEqual(exp.export_workbook(src)["program"]["http"]["port"], 9091)


if __name__ == "__main__":
    unittest.main()
