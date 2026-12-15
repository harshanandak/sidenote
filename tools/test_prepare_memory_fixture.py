"""Synthetic tests for the busy memory fixture. No executable is launched."""
import json
from datetime import datetime, timedelta, timezone
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from prepare_memory_fixture import prepare_busy

NOW = datetime(2026, 11, 10, 12, tzinfo=timezone.utc)


class BusyFixtureTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.meetings = prepare_busy(self.root, now=NOW)
        self.data = json.loads((self.root / "memory/records.json").read_text(encoding="utf-8"))

    def test_counts_meetings_records_and_waiting_proposals(self):
        folders = sorted(path for path in self.meetings.iterdir() if path.is_dir())
        self.assertEqual(len(folders), 20)
        created = []
        titles = []
        for folder in folders:
            manifest = json.loads((folder / "manifest.json").read_text(encoding="utf-8"))
            created.append(datetime.fromtimestamp(manifest["created_at_ms"] / 1000, tz=timezone.utc))
            titles.append(json.loads((folder / "english-summary.json").read_text(encoding="utf-8"))["title"])
        self.assertTrue(all(NOW - timedelta(days=40) <= at <= NOW for at in created))
        self.assertEqual(sum(len(title) > 70 for title in titles), 1)
        records = self.data["records"]
        proposals = self.data["proposals"]
        self.assertEqual(len(records), 140)
        self.assertEqual(len(proposals), 240)
        self.assertTrue(all(record["status"] == "active" for record in records))
        self.assertTrue(all(proposal["status"] == "pending" for proposal in proposals))
        self.assertEqual(sum(proposal["op"] == "supersede" for proposal in proposals), 6)
        self.assertEqual({record["type"] for record in records},
                         {"person", "project", "decision", "commitment", "question", "story"})
        people = {person for record in records for person in record["people"]}
        self.assertEqual(len(people), 10)
        untimestamped = [proposal for proposal in proposals
                         if proposal["sources"] and all("@" not in source["reference"] for source in proposal["sources"])]
        self.assertEqual(len(untimestamped), 5)
        self.assertEqual(sum(len(record["text"]) > 160 for record in records), 1)

    def test_ids_are_unique_and_supersede_targets_are_active(self):
        records = {record["id"]: record for record in self.data["records"]}
        self.assertEqual(len(records), 140)
        proposal_ids = [proposal["id"] for proposal in self.data["proposals"]]
        self.assertEqual(len(proposal_ids), 240)
        self.assertEqual(len(set(proposal_ids)), 240)
        for proposal in self.data["proposals"]:
            if proposal["op"] != "supersede":
                continue
            target = records[proposal["target_id"]]
            self.assertEqual(target["status"], "active")
            self.assertEqual(proposal["target_updated_at"], target["updated_at"])

    def test_busy_fixture_is_deterministic(self):
        with tempfile.TemporaryDirectory() as directory:
            other = Path(directory)
            prepare_busy(other, now=NOW)
            self.assertEqual((self.root / "memory/records.json").read_bytes(),
                             (other / "memory/records.json").read_bytes())


if __name__ == "__main__":
    unittest.main()
