import io
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import Mock
from xml.etree.ElementTree import Element
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "mobile/android/tests"))
from extensions import Device, extension_zip, find_extension


class AndroidExtensionFixtureTests(unittest.TestCase):
    def test_registry_lookup_uses_id_and_includes_disabled_extensions(self):
        extension_id = "a" * 32
        page = Mock()
        find_extension(page, extension_id=extension_id)
        expression = page.read.call_args.args[0]
        self.assertIn("getExtensionsInfo({includeDisabled: true})", expression)
        self.assertIn(f'extension.id === "{extension_id}"', expression)

    def test_native_confirmation_chooses_full_grant_and_dismisses_acknowledgment(self):
        device = Device("org.chromium.chrome.vantaaccept")

        def node(resource_id, text="", checked="false"):
            return Element("node", attrib={"package": device.package, "enabled": "true",
                                           "resource-id": f"{device.package}:id/{resource_id}",
                                           "text": text, "checked": checked})

        name = "Test extension"
        title = node("title", name)
        allow = node("positive_button", "Add extension")
        cancel = node("negative_button", "Cancel")
        full = node("site_access_always_all_sites")
        full_checked = node("site_access_always_all_sites", checked="true")
        ack = node("positive_button", "Got it")
        device.snapshot = Mock(side_effect=[[title, allow, cancel, full],
                                            [title, allow, cancel, full_checked],
                                            [title, ack], []])
        device.tap = Mock()

        device.decide_permission(name, accept=True)

        self.assertEqual([call.args[0] for call in device.tap.call_args_list], [full, allow, ack])

    def test_tabs_fixture_declares_real_popup_content_script_and_dnr(self):
        with zipfile.ZipFile(io.BytesIO(extension_zip("Tabs fixture", tabs_popup=True))) as fixture:
            manifest = json.loads(fixture.read("manifest.json"))
            self.assertEqual(manifest["manifest_version"], 3)
            self.assertEqual(manifest["background"]["service_worker"], "worker.js")
            self.assertIn(manifest["action"]["default_popup"], fixture.namelist())
            self.assertEqual(manifest["content_scripts"][0]["matches"], ["http://127.0.0.1/*"])
            rule_file = manifest["declarative_net_request"]["rule_resources"][0]["path"]
            self.assertEqual(json.loads(fixture.read(rule_file))[0]["action"]["type"], "block")


if __name__ == "__main__":
    unittest.main()
