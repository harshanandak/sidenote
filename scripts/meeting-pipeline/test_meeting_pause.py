"""Exercise the scheduled and explicit script entry with made-up folders only."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SOURCE = Path(__file__).with_name('hex-meeting-watch.ps1')

def fixture_cli(scripts, overrides):
    cli = SOURCE.with_name('hex-pipeline-cli.ps1')
    contract = SOURCE.with_name('job-contract.json')
    shutil.copy2(contract, scripts / contract.name)
    (scripts / cli.name).write_text(cli.read_text() + '\n' + overrides)


class MeetingPause(unittest.TestCase):
    def test_paused_parts_are_held_and_explicit_joined_folder_is_used(self):
        with tempfile.TemporaryDirectory(prefix='sidenote-pause-script-') as tmp:
            root = Path(tmp)
            scripts = root / 'scripts'
            scripts.mkdir()
            shutil.copy2(SOURCE, scripts / SOURCE.name)
            fixture_cli(scripts,
                "function Get-ScriptsNotesEngine { 'scripts' }\n"
                "function Get-PipelineFailure { 'synthetic pipeline failure' }\n")
            (scripts / 'hex-meeting-english.ps1').write_text(
                "param([string]$MeetingDir,[switch]$NotesOnly,[switch]$TranscriptOnly)\n"
                "if ($TranscriptOnly) { [IO.File]::WriteAllText((Join-Path $MeetingDir 'english-transcript.md'), ('[00:00:01.000] Them (English): Synthetic part '+(Split-Path -Leaf $MeetingDir))); return }\n"
                "if (-not $NotesOnly) { throw 'Joined input must use notes only' }\n"
                "[IO.File]::WriteAllText((Join-Path $MeetingDir 'english-summary.json'), '{\"title\":\"Synthetic notes\"}')\n")
            (scripts / 'hex-meeting-quick-title.ps1').write_text(
                "param([string]$MeetingDir)\n"
                "[IO.File]::WriteAllText((Join-Path $MeetingDir 'quick-title.json'), '{\"title\":\"Synthetic title\"}')\n")
            appdata = root / 'appdata'
            physical = appdata / 'hex/meetings/100-1'
            state = root / 'state'
            joined = state / 'local/meeting-inputs/100-1'
            for folder in (physical, joined):
                folder.mkdir(parents=True)
                (folder / 'manifest.json').write_text(json.dumps(dict(status='complete', duration_ms=60000)))
                (folder / 'transcript.ndjson').write_text('{"start_ms":0,"text":"Only synthetic words."}')
            (joined / 'sidenote-parts.json').write_text(json.dumps([dict(id='100-1',duration_ms=60000),dict(id='200-2',duration_ms=60000)]))
            store = state / 'local/meeting-parts'
            store.mkdir()
            (store / '100-1.json').write_text(json.dumps(dict(id='100-1', parts=[dict(id='100-1')], phase='Paused')))
            local = root / 'localappdata'
            local.mkdir()
            env = os.environ | dict(APPDATA=str(appdata), LOCALAPPDATA=str(local), SIDENOTE_DATA_DIR=str(state))
            command = ['powershell.exe', '-NoProfile', '-NonInteractive', '-File', str(scripts / SOURCE.name)]
            flags = getattr(subprocess, 'CREATE_NO_WINDOW', 0)
            result = subprocess.run(command, env=env, check=True, creationflags=flags, timeout=30, capture_output=True)
            self.assertFalse((physical / 'english-summary.json').exists(),result.stdout.decode())
            self.assertFalse((physical / 'quick-title.json').exists())
            pending = appdata / 'hex/meetings/200-2'
            pending.mkdir()
            (pending / 'manifest.json').write_text(json.dumps(dict(status='complete', created_at_ms=200, duration_ms=60000)))
            (pending / 'transcript.ndjson').write_text('{"start_ms":0,"text":"A pending synthetic part."}')
            (store / '100-1.json').write_text(json.dumps(dict(id='100-1', parts=[dict(id='100-1')], phase='Paused', pending_start_ms=200)))
            subprocess.run(command, env=env, check=True, creationflags=flags, timeout=30, capture_output=True)
            self.assertFalse((pending / 'english-summary.json').exists())
            self.assertFalse((pending / 'quick-title.json').exists())
            subprocess.run(command + ['-MeetingFolders', str(joined)], env=env, check=True,
                           creationflags=flags, timeout=30, capture_output=True)
            self.assertTrue((joined / 'english-summary.json').exists())
            text=(joined / 'english-transcript.md').read_text()
            self.assertLess(text.index('Synthetic part 100-1'),text.index('Synthetic part 200-2'))
            self.assertIn('[00:01:01.000]',text)
            self.assertFalse((physical / 'english-summary.json').exists())

    def test_joined_notes_only_uses_transcript_without_hex_or_audio(self):
        with tempfile.TemporaryDirectory(prefix='sidenote-joined-notes-') as tmp:
            root=Path(tmp)
            scripts=root/'scripts'
            scripts.mkdir()
            source=SOURCE.with_name('hex-meeting-english.ps1')
            shutil.copy2(source,scripts/source.name)
            fixture_cli(scripts, r"""
$script:JobContract=[pscustomobject]@{preserve_completed=$true;summary_file='english-summary.json'}
function Get-ScriptsNotesEngine { 'scripts' }
function Enter-NotesEngine($folder) { [IO.File]::Open((Join-Path $folder 'synthetic.lock'),[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None) }
function Read-HexPrompt($path) { 'Synthetic prompt' }
function Get-PipelineFailure($record) { $record.Exception.Message }
function Invoke-HexCli {
    param($CliArgs,$TimeoutSeconds,$Stage)
    if ($Stage -notin @('render','tasks')) { throw 'Unexpected audio or Hex stage' }
    [IO.File]::AppendAllText($env:SIDENOTE_TEST_TRACE,$Stage+"`n")
}
""")
            (scripts/'hex-meeting-quick-title.ps1').write_text('param($MeetingDir)\n')
            (scripts/'hex-meeting-compare-delayed.ps1').write_text("throw 'Joined meeting must not run Hex comparison'\n")
            (scripts/'hex-meeting-notes.ps1').write_text(r"""
param($InputFile,$OutFile,$MeetingDir,$NotesClaim,$Project,$Model)
Copy-Item -LiteralPath $InputFile -Destination (Join-Path $MeetingDir 'notes-request.txt')
[IO.File]::WriteAllText($OutFile,'{"title":"Synthetic joined notes","context":[],"topics":[],"todo":[],"to_settle":[]}')
""")
            folder=root/'100-1'
            folder.mkdir()
            (folder/'manifest.json').write_text('{"status":"complete","created_at_ms":100}')
            (folder/'sidenote-parts.json').write_text('[]')
            transcript='[00:00:01.000] You (English): First synthetic part.\n[00:01:01.000] Them (English): Second synthetic part.\n'
            (folder/'english-transcript.md').write_text(transcript)
            for name in ('appdata','localappdata','profile'):
                (root/name).mkdir()
            trace=root/'trace.txt'
            env=os.environ|dict(APPDATA=str(root/'appdata'),LOCALAPPDATA=str(root/'localappdata'),
                                USERPROFILE=str(root/'profile'),SIDENOTE_TEST_TRACE=str(trace),SIDENOTE_DATA_DIR=str(root/'state'))
            result=subprocess.run(['powershell.exe','-NoProfile','-NonInteractive','-File',str(scripts/source.name),
                                   '-MeetingDir',str(folder),'-NotesOnly'],env=env,capture_output=True,
                                  creationflags=getattr(subprocess,'CREATE_NO_WINDOW',0),timeout=30)
            self.assertEqual(result.returncode,0,result.stderr.decode(errors='replace'))
            self.assertEqual(trace.read_text().splitlines(),['render','tasks'])
            request=(folder/'notes-request.txt').read_text()
            self.assertLess(request.index('First synthetic part'),request.index('Second synthetic part'))
            self.assertEqual((folder/'english-transcript.md').read_text(),transcript)
            self.assertTrue((folder/'english-summary.json').exists())
            self.assertFalse((root/'profile/Documents').exists())

    def test_transcript_only_reuses_a_finished_part_without_notes(self):
        with tempfile.TemporaryDirectory(prefix='sidenote-part-cache-') as tmp:
            root=Path(tmp); scripts=root/'scripts'; scripts.mkdir(); folder=root/'100-1'; folder.mkdir()
            source=SOURCE.with_name('hex-meeting-english.ps1'); shutil.copy2(source,scripts/source.name)
            fixture_cli(scripts, "function Get-ScriptsNotesEngine { 'scripts' }\nfunction Get-PipelineFailure($record) { $record.Exception.Message }\nfunction Enter-NotesEngine { throw 'A cached part must not start work' }\n")
            text='[00:00:01.000] You (English): A cached synthetic part.\n'
            (folder/'english-transcript.md').write_text(text)
            env=os.environ|dict(APPDATA=str(root/'appdata'),LOCALAPPDATA=str(root/'localappdata'),USERPROFILE=str(root/'profile'),SIDENOTE_DATA_DIR=str(root/'state'))
            result=subprocess.run(['powershell.exe','-NoProfile','-NonInteractive','-File',str(scripts/source.name),'-MeetingDir',str(folder),'-TranscriptOnly'],env=env,capture_output=True,creationflags=getattr(subprocess,'CREATE_NO_WINDOW',0),timeout=30)
            self.assertEqual(result.returncode,0,result.stderr.decode(errors='replace'))
            self.assertEqual((folder/'english-transcript.md').read_text(),text)
            self.assertFalse((folder/'english-summary.json').exists())

    def _prepare_english_fixture(self, root, *, run_real_render=False, race_transcript_text=None, notes_title='Synthetic notes'):
        scripts = root / 'scripts'
        scripts.mkdir()
        source = SOURCE.with_name('hex-meeting-english.ps1')
        shutil.copy2(source, scripts / source.name)
        shutil.copy2(SOURCE.with_name('hex-meeting-render.py'), scripts / 'hex-meeting-render.py')
        shutil.copy2(SOURCE.with_name('hex-pipeline-run.py'), scripts / 'hex-pipeline-run.py')
        (scripts / 'hex-meeting-quick-title.ps1').write_text('param($MeetingDir)\n', encoding='utf-8')
        (scripts / 'hex-meeting-compare-delayed.ps1').write_text("param($MeetingDir)\n", encoding='utf-8')
        notes_json = json.dumps(dict(
            title=notes_title,
            date='2026-12-01',
            context=['Synthetic context for ' + notes_title],
            topics=[dict(title='Topic', points=[dict(type='discussed', text='Notes for ' + notes_title)])],
            todo=[],
            to_settle=[],
        ))
        notes_fixture = root / 'fixture-notes.json'
        notes_fixture.write_text(notes_json, encoding='utf-8')
        (scripts / 'hex-meeting-notes.ps1').write_text(
            "param($InputFile,$OutFile,$MeetingDir,$NotesClaim,$Project,$Model)\n"
            "[IO.File]::Copy($InputFile, (Join-Path $MeetingDir 'notes-request.txt'))\n"
            "[IO.File]::Copy($env:SIDENOTE_TEST_NOTES, $OutFile, $true)\n",
            encoding='utf-8',
        )
        render_block = (
            "if ($Stage -eq 'render') {\n"
            "    & $env:SIDENOTE_TEST_PYTHON -I (Join-Path $PSScriptRoot 'hex-meeting-render.py') $env:SIDENOTE_TEST_MEETING\n"
            "    if ($LASTEXITCODE -ne 0) { throw 'render failed' }\n"
            "    return\n"
            "}\n"
        ) if run_real_render else ""
        if race_transcript_text is not None:
            (root / 'fixture-raced.md').write_bytes(race_transcript_text.encode('utf-8'))
            race_block = "[IO.File]::Copy($env:SIDENOTE_TEST_RACED, (Join-Path $env:SIDENOTE_TEST_MEETING 'english-transcript.md'), $true)\n"
        else:
            race_block = ""
        fixture_cli(scripts, f"""
$script:JobContract=[pscustomobject]@{{preserve_completed=$true;summary_file='english-summary.json'}}
function Get-ScriptsNotesEngine {{ 'scripts' }}
function Enter-NotesEngine($folder) {{ [IO.File]::Open((Join-Path $folder 'synthetic.lock'),[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None) }}
function Read-HexPrompt($path) {{ 'Synthetic prompt' }}
function Get-PipelineFailure($record) {{ $record.Exception.Message }}
function Invoke-HexCli {{
    param($Kind,$CliArgs,$InputFile,$OutputFile,$Model,$TimeoutSeconds,$WorkingDirectory,$Stage)
    $utf8Local = New-Object Text.UTF8Encoding($false)
    if ($Stage -eq 'prepare') {{
        $idx = [Array]::IndexOf($CliArgs, '--temp')
        $tmpDir = $CliArgs[$idx + 1]
        [IO.File]::WriteAllText((Join-Path $tmpDir 'audio-analysis.json'), '{{"segment_count":1,"duration_seconds":10,"asr_passes":1,"remote_speakers":0}}', $utf8Local)
        return
    }}
    if ($Stage -eq 'transcribe') {{
        $idx = [Array]::IndexOf($CliArgs, '--temp')
        $tmpDir = $CliArgs[$idx + 1]
        [IO.File]::WriteAllText((Join-Path $tmpDir 'asr-timings.json'), '{{"te":{{"seconds":0.1}},"hi":{{"seconds":0.1}}}}', $utf8Local)
        [IO.File]::WriteAllText((Join-Path $tmpDir 'chunks.json'), '[{{"Id":1,"Start":0,"End":1,"AudioStart":0,"AudioEnd":1,"Speaker":"Them","Track":"system.wav","Telugu":"hello","Hindi":"hello"}}]', $utf8Local)
        return
    }}
    if ($Stage -eq 'translate') {{
        {race_block}
        [IO.File]::WriteAllText($OutputFile, '[00:00:00.000] Them (English): Contoso translated line.', $utf8Local)
        return
    }}
    {render_block}
}}
""")
        appdata = root / 'appdata'
        hex_ver = appdata / 'hex/versions/0.0.0'
        hex_ver.mkdir(parents=True)
        (appdata / 'hex/current-version').write_text('0.0.0', encoding='utf-8')
        (hex_ver / 'hex.exe').write_bytes(b'')
        fake_bin = root / 'bin'
        fake_bin.mkdir()
        (fake_bin / 'uv.cmd').write_text('@echo off\r\nexit /b 0\r\n', encoding='utf-8')
        for name in ('localappdata', 'profile', 'state'):
            (root / name).mkdir()
        docs = root / 'profile/Documents/Hex Meetings'
        docs.mkdir(parents=True)
        return scripts, appdata, docs, fake_bin

    def _run_english(self, root, scripts, appdata, docs, fake_bin, folder, extra_args=()):
        import sys
        env = os.environ | dict(
            APPDATA=str(appdata),
            LOCALAPPDATA=str(root / 'localappdata'),
            USERPROFILE=str(root / 'profile'),
            SIDENOTE_DATA_DIR=str(root / 'state'),
            SIDENOTE_TEST_PYTHON=sys.executable,
            SIDENOTE_TEST_MEETING=str(folder),
            SIDENOTE_TEST_NOTES=str(root / 'fixture-notes.json'),
            SIDENOTE_TEST_RACED=str(root / 'fixture-raced.md'),
            HEX_EXPORT_ROOTS=str(docs),
            PATH=str(fake_bin) + os.pathsep + os.environ.get('PATH', ''),
        )
        return subprocess.run(
            ['powershell.exe', '-NoProfile', '-NonInteractive', '-File',
             str(scripts / 'hex-meeting-english.ps1'), '-MeetingDir', str(folder), *extra_args],
            env=env, capture_output=True, text=True, encoding='utf-8', errors='replace',
            creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0), timeout=30,
        )

    def test_no_notes_yet_writes_summary_and_transcript(self):
        with tempfile.TemporaryDirectory(prefix='sidenote-write-new-') as tmp:
            root = Path(tmp)
            scripts, appdata, docs, fake_bin = self._prepare_english_fixture(
                root, run_real_render=True, notes_title='Northwind Kickoff',
            )
            folder = root / '100-1'
            folder.mkdir()
            (folder / 'system.wav').write_bytes(b'RIFF')
            transcript_run = self._run_english(root, scripts, appdata, docs, fake_bin, folder, ['-TranscriptOnly'])
            self.assertEqual(transcript_run.returncode, 0, transcript_run.stderr)
            transcript_bytes = (folder / 'english-transcript.md').read_bytes()
            self.assertFalse(transcript_bytes.startswith(b'\xef\xbb\xbf'))
            self.assertIn(b'Contoso translated line.', transcript_bytes)
            notes_run = self._run_english(root, scripts, appdata, docs, fake_bin, folder, ['-NotesOnly'])
            self.assertEqual(notes_run.returncode, 0, notes_run.stderr)
            summary_bytes = (folder / 'english-summary.json').read_bytes()
            self.assertFalse(summary_bytes.startswith(b'\xef\xbb\xbf'))
            self.assertEqual(json.loads(summary_bytes.decode('utf-8'))['title'], 'Northwind Kickoff')
            self.assertIn('Northwind Kickoff', (folder / 'english-summary.md').read_text(encoding='utf-8'))
            self.assertEqual(list(folder.glob('*.tmp')), [])

    def test_existing_summary_is_kept_and_rendered_outputs_match_it(self):
        with tempfile.TemporaryDirectory(prefix='sidenote-keep-summary-') as tmp:
            root = Path(tmp)
            scripts, appdata, docs, fake_bin = self._prepare_english_fixture(
                root, run_real_render=True, notes_title='Contoso Refused Notes',
            )
            folder = root / '100-1'
            folder.mkdir()
            kept_summary_bytes = (
                '{\n  "title":  "Northwind Kept Notes",\n'
                '  "date": "2026-12-01",\n'
                '  "context": ["Kept context for Northwind."],\n'
                '  "topics": [{"title": "Kept", "points": [{"type": "discussed", "text": "Keep Northwind."}]}],\n'
                '  "todo": [],\n  "to_settle": []\n}\n'
            ).encode('utf-8')
            (folder / 'english-summary.json').write_bytes(kept_summary_bytes)
            (folder / 'english-transcript.md').write_text('[00:00:01.000] Them (English): Northwind transcript.\n', encoding='utf-8')
            result = self._run_english(root, scripts, appdata, docs, fake_bin, folder, ['-NotesOnly'])
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((folder / 'english-summary.json').read_bytes(), kept_summary_bytes)
            siblings = list(folder.glob('english-summary.new-*.json'))
            self.assertEqual(len(siblings), 1, list(folder.iterdir()))
            self.assertFalse(siblings[0].read_bytes().startswith(b'\xef\xbb\xbf'))
            self.assertEqual(json.loads(siblings[0].read_text(encoding='utf-8'))['title'], 'Contoso Refused Notes')
            self.assertIn('Kept existing english-summary.json unchanged', result.stdout)
            self.assertIn(siblings[0].name, result.stdout)
            self.assertEqual(list(folder.glob('*.bak')), [])
            self.assertEqual(list(folder.glob('*.tmp')), [])
            summary_md = (folder / 'english-summary.md').read_text(encoding='utf-8')
            self.assertIn('Northwind Kept Notes', summary_md)
            self.assertNotIn('Contoso Refused Notes', summary_md)
            pages = [p for p in (docs / 'Viewer').glob('*.html') if p.name != 'index.html']
            self.assertEqual(len(pages), 1)
            page_html = pages[0].read_text(encoding='utf-8')
            self.assertIn('Northwind Kept Notes', page_html)
            self.assertNotIn('Contoso Refused Notes', page_html)
            copies = list(docs.glob('*English Summary*.md'))
            self.assertEqual(len(copies), 1)
            copy_text = copies[0].read_text(encoding='utf-8')
            self.assertIn('Northwind Kept Notes', copy_text)
            self.assertNotIn('Contoso Refused Notes', copy_text)

    def test_existing_transcript_keeps_bytes_and_copies_kept_text(self):
        with tempfile.TemporaryDirectory(prefix='sidenote-keep-transcript-') as tmp:
            root = Path(tmp)
            scripts, appdata, docs, fake_bin = self._prepare_english_fixture(
                root, run_real_render=True, notes_title='Fabrikam New Summary',
            )
            folder = root / '100-1'
            folder.mkdir()
            (folder / 'system.wav').write_bytes(b'RIFF')
            kept_transcript = b'# Full English transcript\r\n\r\n[00:00:01.000] Them (English): Northwind kept transcript.\r\n'
            (folder / 'english-transcript.md').write_bytes(kept_transcript)
            result = self._run_english(root, scripts, appdata, docs, fake_bin, folder)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((folder / 'english-transcript.md').read_bytes(), kept_transcript)
            request = (folder / 'notes-request.txt').read_text(encoding='utf-8-sig')
            self.assertIn('## Transcript\n[00:00:01.000] Them (English): Northwind kept transcript.', request)
            self.assertNotIn('Contoso translated line.', request)
            siblings = list(folder.glob('english-transcript.new-*.md'))
            self.assertEqual(len(siblings), 1, list(folder.iterdir()))
            self.assertIn('Contoso translated line.', siblings[0].read_text(encoding='utf-8'))
            self.assertIn('Kept existing english-transcript.md unchanged', result.stdout)
            self.assertIn(siblings[0].name, result.stdout)
            copies = list(docs.glob('*English Transcript*.md'))
            self.assertEqual(len(copies), 1)
            self.assertEqual(copies[0].read_bytes(), kept_transcript)
            self.assertEqual(list(folder.glob('*.bak')), [])
            self.assertEqual(list(folder.glob('*.tmp')), [])

    def test_full_run_uses_transcript_created_during_translation(self):
        with tempfile.TemporaryDirectory(prefix='sidenote-full-race-') as tmp:
            root = Path(tmp)
            raced = '[00:00:00.000] Them (English): Northwind raced transcript.\n'
            fixture = self._prepare_english_fixture(root, run_real_render=True, race_transcript_text=raced)
            folder = root / '100-1'
            folder.mkdir()
            (folder / 'system.wav').write_bytes(b'RIFF')
            result = self._run_english(root, *fixture, folder)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((folder / 'english-transcript.md').read_bytes(), raced.encode())
            request = (folder / 'notes-request.txt').read_text(encoding='utf-8-sig')
            self.assertIn(raced.strip(), request)
            self.assertNotIn('Contoso translated line.', request)
            self.assertEqual(len(list(folder.glob('english-transcript.new-*.md'))), 1)

    def test_target_appearing_between_check_and_move_is_kept(self):
        with tempfile.TemporaryDirectory(prefix='sidenote-race-transcript-') as tmp:
            root = Path(tmp)
            raced_text = '[00:00:00.000] Them (English): Northwind raced transcript.\n'
            scripts, appdata, docs, fake_bin = self._prepare_english_fixture(
                root, race_transcript_text=raced_text,
            )
            folder = root / '100-1'
            folder.mkdir()
            (folder / 'system.wav').write_bytes(b'RIFF')
            result = self._run_english(root, scripts, appdata, docs, fake_bin, folder, ['-TranscriptOnly'])
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((folder / 'english-transcript.md').read_bytes(), raced_text.encode('utf-8'))
            siblings = list(folder.glob('english-transcript.new-*.md'))
            self.assertEqual(len(siblings), 1, list(folder.iterdir()))
            self.assertIn('Contoso translated line.', siblings[0].read_text(encoding='utf-8'))
            self.assertIn('Kept existing english-transcript.md unchanged', result.stdout)
            self.assertIn(siblings[0].name, result.stdout)
            self.assertEqual(list(folder.glob('*.tmp')), [])

    def test_joined_meeting_after_prepare_script_update_writes_new_summary(self):
        with tempfile.TemporaryDirectory(prefix='sidenote-joined-update-') as tmp:
            root = Path(tmp)
            scripts, appdata, docs, fake_bin = self._prepare_english_fixture(
                root, run_real_render=True, notes_title='Fabrikam Joined Update',
            )
            folder = root / '100-1'
            folder.mkdir()
            (folder / 'manifest.json').write_text('{"status":"complete","created_at_ms":100}', encoding='utf-8')
            (folder / 'sidenote-parts.json').write_text('[{"id":"100-1","duration_ms":60000},{"id":"200-2","duration_ms":60000}]', encoding='utf-8')
            (folder / 'english-transcript.md').write_text(
                '[00:00:01.000] You (English): First part.\n[00:01:01.000] Them (English): Second part.\n',
                encoding='utf-8',
            )
            previous = b'{"title":"Northwind Previous Summary"}\n'
            (folder / 'previous-summary.json').write_bytes(previous)
            result = self._run_english(root, scripts, appdata, docs, fake_bin, folder, ['-NotesOnly'])
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads((folder / 'english-summary.json').read_text(encoding='utf-8'))['title'], 'Fabrikam Joined Update')
            self.assertEqual((folder / 'previous-summary.json').read_bytes(), previous)
            self.assertEqual(list(folder.glob('english-summary.new-*.json')), [])
            self.assertEqual(list(folder.glob('*.tmp')), [])

if __name__ == '__main__':
    unittest.main()
