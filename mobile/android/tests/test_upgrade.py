import unittest
from dataclasses import replace
from pathlib import Path

from upgrade import Apk, PACKAGE, RETAINED_FIELDS, require_replay, require_retention, require_upgrade_pair


class UpgradeChecks(unittest.TestCase):
    def test_release_pairs_require_the_same_package_and_signer_and_a_higher_version(self):
        old = Apk(Path("old.apk"), PACKAGE, 1, "signer", "old hash")
        new = Apk(Path("new.apk"), PACKAGE, 2, "signer", "new hash")
        require_upgrade_pair(old, new)
        for candidate, message in ((replace(new, package="unrelated.app"), "package changed"),
                                   (replace(new, signer="different"), "signer changed"),
                                   (replace(new, version=1), "greater versionCode")):
            with self.subTest(message=message), self.assertRaisesRegex(RuntimeError, message):
                require_upgrade_pair(old, candidate)

    def test_loss_of_a_profile_or_credential_or_offline_edit_fails_retention(self):
        before = dict.fromkeys(RETAINED_FIELDS, "preserved") | {"version": 1, "last_update": 100}
        after = before | {"version": 2, "last_update": 200}
        require_retention(before, after, 2)
        for field in ("profiles", "profile_dirs", "credential_ciphertexts", "decrypted_credentials", "outbox", "edits"):
            with self.subTest(field=field), self.assertRaisesRegex(RuntimeError, field):
                require_retention(before, after | {field: "lost"}, 2)

    def test_reinstall_does_not_count_as_a_data_preserving_upgrade(self):
        before = dict.fromkeys(RETAINED_FIELDS, "preserved") | {"version": 1, "last_update": 100}
        after = before | {"version": 2, "last_update": 200, "first_install": 200}
        with self.assertRaisesRegex(RuntimeError, "first_install"):
            require_retention(before, after, 2)

    def test_replay_rejects_extra_nodes_and_changed_payloads(self):
        edit = {"scope_id": "scope", "node_uuid": "node", "title": "offline"}
        baseline = {"scope": {"sync_version": 1, "nodes": []}}
        saved = {"node_uuid": "node", "title": "offline", "is_deleted": False}
        updated = {"scope": {"sync_version": 2, "nodes": [saved]}}
        require_replay(baseline, updated, [edit])
        for bad in ([saved, saved | {"node_uuid": "duplicate"}], [saved | {"title": "changed"}]):
            with self.subTest(nodes=bad), self.assertRaises(RuntimeError):
                require_replay(baseline, {"scope": {"sync_version": 2, "nodes": bad}}, [edit])


if __name__ == "__main__":
    unittest.main()
