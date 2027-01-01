import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

from wal_pages import report


class PageTest(unittest.TestCase):
    def test_reuse_across_commits(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / 'live'
            db = sqlite3.connect(path)
            db.executescript('''
                PRAGMA page_size=1024;
                PRAGMA auto_vacuum=NONE;
                PRAGMA journal_mode=WAL;
                CREATE TABLE first(value);
                PRAGMA wal_checkpoint(TRUNCATE);
            ''')
            (root / 'base').write_bytes(path.read_bytes())
            db.executescript('''
                INSERT INTO first VALUES (1);
                DROP TABLE first;
                CREATE TABLE second(value);
                CREATE INDEX lookup ON second(value);
            ''')
            wal = (root / 'live-wal').read_bytes()
            db.close()
            (root / 'frames').write_bytes(wal)
            output = root / 'report.json'
            report(tmp, dict(page_bytes=1024, commits=4, wal_bytes=len(wal),
                             frames=(len(wal) - 32) // 1048), output)
            result = json.loads(output.read_text())
            self.assertEqual(32 + sum(t['bytes'] for t in result['totals']), len(wal))
            first, drop, second, index = result['commits']
            self.assertEqual(first, [dict(page=2, kind='table', name='first', state='retained')])
            self.assertTrue(any(f['state'] == 'unknown' for f in drop))
            self.assertIn(dict(page=2, kind='table', name='second', state='reused'), second)
            self.assertIn(dict(page=3, kind='index', name='lookup', state='allocated'), index)
