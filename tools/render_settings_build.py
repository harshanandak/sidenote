# Maintainer tool: used for releases and proofs, not needed to contribute.
"""Render Settings in the isolated offscreen application, never on the desktop."""
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from hashlib import sha256 as hash_bytes
from pathlib import Path
import argparse,json,math,os,re,subprocess,sys,shutil,tempfile
ROOT=Path(__file__).resolve().parents[1]
OUT=ROOT/'artifacts/settings-build'
STATE=ROOT/'target/settings-build-render'
EXE=Path(os.environ.get('CARGO_TARGET_DIR',str(ROOT/'target')))/'x86_64-pc-windows-gnu/debug/sidenote.exe'
sys.path.insert(0,str(ROOT/'tools'))
from frame_contracts import FPS, OUTPUTS, VISIBILITY_SCOPE, assert_composed, load_contract, require, sha256
from gnu_toolchain import gnu_bin
from prepare_people_fixture import prepare
FRAME_CONTRACTS={
 'saved-meeting':ROOT/'tools/frame-contracts/saved-meeting.json',
 'ask':ROOT/'tools/frame-contracts/ask.json',
 'live-pill':ROOT/'tools/frame-contracts/live-pill.json',
}
SETTINGS_PAGES=[('general','settings-general',900),('meetings-recording','settings-recording',2200),('meetings-summaries','settings-summaries',1200),('meetings-tasks','settings-tasks',900),('meetings-engine','settings-engine',4600),('meetings-engine-invalid','settings-engine-invalid',4600),('meetings-engine-notes-error','settings-engine-notes-error',4600),('prompt-library','settings-prompts',1800),('prompts-edited','settings-prompts-edited',900),('prompts-diff','settings-prompts-diff',900),('prompts-sort','settings-prompts-sort',900),('prompts-redo','settings-prompts-redo',900),('prompts-conflict','settings-prompts-conflict',900),('prompts-readonly','settings-prompts-readonly',900),('people','settings-people',1800),('people-external','people-external',1800),('hex-dictation','settings-hex',1800),('models-agents','settings-helpers',3200),('models-speech','settings-speech',1400),('connected-apps','settings-mcp-mixed',2200),('appearance','settings-appearance',900),('sync','settings-sync',900),('privacy-data','settings-privacy',1800),('updates','settings-updates',900),('diagnostics','settings-diagnostics',1800)]

SETTINGS_PAGES.append(('experimental', 'settings-experimental', 900))
SETTINGS_PAGES.append(('notes-input-refusal', 'screens-summary', 1200))
SETTINGS_PAGES.append(('notes-capture-refusal', 'screens-summary', 1200))
SETTINGS_PAGES.append(('notes-routing-wait', 'screens-summary', 1200))
SETTINGS_PAGES.append(('notes-routing-wait-list', 'screens-summary', 1200))


def unique_names(pairs, *, ignore_case=False):
 catalog={}
 seen=set()
 for name,value in pairs:
  key=name.casefold() if ignore_case else name
  if key in seen:
   raise ValueError(f'duplicate render name: {name}')
  seen.add(key)
  catalog[name]=value
 return catalog


def render_name(value):
 return isinstance(value,str) and re.fullmatch(r'[A-Za-z0-9-]+',value) is not None


def load_render_pages(directory):
 pages=SETTINGS_PAGES.copy()
 for path in sorted(directory.glob('*.json')):
  rows=json.loads(path.read_text(encoding='utf-8'))
  if not isinstance(rows,list):
   raise ValueError(f'{path.name}: expected a render page array')
  for index,row in enumerate(rows,1):
   if not isinstance(row,list) or len(row)!=3:
    raise ValueError(f'{path.name}: invalid render page row {index}')
   name,scene,height=row
   if not (render_name(name) and render_name(scene) and type(height) is int and height>0):
    raise ValueError(f'{path.name}: invalid render page row {index}')
   pages.append((name,scene,height))
 names=RESERVED_PICTURES+[name for name,_,_ in pages]
 unique_names(((name,None) for name in names),ignore_case=True)
 return pages


def contract_render_args(case, directory):
 width,height=case['size']
 at=str(case['at'])
 # A one-frame strip crops the same readback used for the full snapshot.
 return ['--size',f'{width}x{height}','--scale',str(case['scale']),
         '--snap',str(directory/OUTPUTS['png']),'--tree',str(directory/OUTPUTS['tree']),
         '--strip',str(directory/OUTPUTS['crop']),'--crop',','.join(map(str,case['crop'])),
         '--at',at,'--start',at,'--fps',str(FPS),'--frames','1']


def render(job, allow_missing_scene=False, *, flow_at=None, video=None, picture_phase=None,
           picker_flow=False, video_frames=None, contract=None, run_dir=None):
 name,scene,width,theme,height,events=job
 tool_path=os.pathsep.join((str(gnu_bin()),os.environ.get('PATH','')))
 base=OUT/f'settings-{name}-{width}-{theme}'
 state=STATE/base.name
 if contract is not None:
  case=contract['case']
  base=run_dir/f'{name}-{width}x{height}-{theme}'
  base.mkdir()
  state=base/'fixture'
 for d in ('appdata','localappdata','peers'):(state/d).mkdir(parents=True,exist_ok=True)
 fixture=json.loads((ROOT/'tools/ui-fixtures/hex.json').read_text(encoding='utf-8'))
 fixture['settings']+=json.loads((ROOT/'tools/ui-fixtures/settings-recording.json').read_text(encoding='utf-8'))
 (state/'hex-fixture.json').write_text(json.dumps(fixture),encoding='utf-8')
 features=dict(tasks=True,memory=True,daily_check=True,projects=True)
 if scene in ('settings-experimental', 'sidebar-experiments-off'):
  features=dict(tasks=True,people=False,projects=False,memory=False,annotations=False,indic_engine=False,translation=False)
 (state/'config.json').write_text(json.dumps(dict(version=1,features=features)),encoding='utf-8')
 (state/'projects.json').write_text(json.dumps(dict(projects=['Northwind Atlas','Northwind Field Guide'],aliases={})),encoding='utf-8')
 meetings=prepare(state)
 if scene in ('memory-pending','memory-review-view','memory-all','memory-accepted'):
  from prepare_memory_fixture import prepare_busy
  meetings=prepare_busy(state,now=datetime(2026,11,10,12,tzinfo=timezone.utc))
 elif scene=='memory-empty':
  from prepare_memory_fixture import prepare as prepare_memory
  meetings=prepare_memory(state,empty=True,now=datetime(2026,11,10,12,tzinfo=timezone.utc))
 elif scene in ('memory','memory-panel'):
  from prepare_memory_fixture import prepare as prepare_memory
  meetings=prepare_memory(state,now=datetime(2026,11,10,12,tzinfo=timezone.utc))
 if scene.startswith('screens-') or scene in ('meeting-reading-review','tasks-panel','tasks-advanced'):
  meetings=state/'screen-meetings'
  shutil.copytree(ROOT/'tools/ui-fixtures/screens/meetings',meetings,dirs_exist_ok=True)
  summary=meetings/'1793955600000-1/english-summary.json'
  if name in ('notes-routing-wait', 'notes-routing-wait-list'):
   jobs=state/'local/notes-jobs'
   jobs.mkdir(parents=True,exist_ok=True)
   receipt=dict(state='input_blocked' if picture_phase=='before' else 'queued',
                message='waiting for transcript revision')
   (jobs/f'{summary.parent.name}.json').write_text(json.dumps(receipt),encoding='utf-8')
   if name=='notes-routing-wait-list':
    events=[tap('meeting-back')]
  if name in ('notes-input-refusal', 'notes-capture-refusal'):
   shutil.copytree(ROOT/'tools/ui-fixtures/notes-input-refusal',state/'local',dirs_exist_ok=True)
   prepared=state/'local/meeting-inputs'/summary.parent.name
   shutil.copytree(summary.parent,prepared,dirs_exist_ok=True)
   if name=='notes-capture-refusal':
    revision='ended:1:'+'a'*64
    receipt=state/'local/notes-jobs'/f'{summary.parent.name}.json'
    receipt.write_text(json.dumps(dict(state='queued',input_revision=revision,request='redo_tasks')),encoding='utf-8')
    (prepared/'sidenote-notes-binding-1').write_bytes(revision.encode('ascii'))
    meeting=json.loads((state/'local/meeting-parts'/receipt.name).read_text(encoding='utf-8'))
    (prepared/'sidenote-parts.json').write_text(json.dumps(meeting['parts']),encoding='utf-8')
    manifest=prepared/'manifest.json'
    manifest.write_text(json.dumps(dict(json.loads(manifest.read_text(encoding='utf-8')),notes_requested_at_ms=1)),encoding='utf-8')
    (prepared/'transcript.ndjson').write_bytes(b'{"start_ms":1000,"text":"Synthetic capture"}\n')
    (prepared/'sidenote-part-baselines.bin').write_bytes(b'invalid frames')
  if '-tabs-' in name:
   # The older tabbed meeting layout (off by default) is a saved preference.
   (meetings/'local').mkdir(parents=True,exist_ok=True)
   (meetings/'local'/'ui.json').write_text(json.dumps({'meeting_tabs':True}),encoding='utf-8')
  if name.startswith(('meeting-lift-', 'meeting-refine-')):
   jobs=state/'local/notes-jobs'
   jobs.mkdir(parents=True)
   (jobs/'1793955600000-1.json').write_text(json.dumps({
    'state':'done','fallback':False,'tasks_failed':True,'transcript_revision':'a'*64,
    'routing_fallbacks':[{'reason':{'cpu_language_models_missing':{'ready':2}}}],
   }),encoding='utf-8')
   if '-clean-' in name:
    (jobs/'1793955600000-1.json').unlink()
   if '-banner-' in name:
    (jobs/'1793955600000-1.json').write_text(json.dumps({'state':'done','fallback':True,'tasks_failed':False,'transcript_revision':'a'*64,'routing_fallbacks':[]}),encoding='utf-8')
   if name.startswith('meeting-refine-p3-'):
    if '-confirmed-' in name:
     projects=state/'projects.json'
     data=json.loads(projects.read_text(encoding='utf-8'))
     data['meeting_projects']={summary.parent.name:'Northwind Atlas'}
     projects.write_text(json.dumps(data),encoding='utf-8')
    elif '-unassigned-' not in name:
     (summary.parent/'tasks.json').write_text('{"meeting_project":"Northwind Atlas"}',encoding='utf-8')
  elif scene.startswith('screens-'):
   value=json.loads(summary.read_text(encoding='utf-8'));value['title']='Planning the next Northwind workshop, partner review, delivery timeline and follow-up decisions for the whole team'
   summary.write_text(json.dumps(value),encoding='utf-8')
 env={key: value for key, value in os.environ.items() if not key.startswith('HEX_MEETING_')}
 env.update({'SIDENOTE_DATA_DIR':str(state),'XDG_CONFIG_HOME':str(state/'config'),'XDG_DATA_HOME':str(state/'data'),'XDG_STATE_HOME':str(state/'xdg-state'),'XDG_CACHE_HOME':str(state/'cache')})
 env|={'PATH':tool_path,'HOME':str(state/'home'),'USERPROFILE':str(state/'home'),'CODEX_HOME':str(state/'codex'),'APPDATA':str(state/'appdata'),'LOCALAPPDATA':str(state/'localappdata'),'SIDENOTE_STATE_DIR':str(state)}
 args=[str(EXE),'--meetings-dir',str(meetings),'--data-dir',str(state),'--peers-dir',str(state/'peers'),'--scene',scene,'--theme',theme]
 if contract is None:
  args+=['--size',f'{width}x{height}','--scale','1']
 if contract is not None:
  files=[p for p in state.rglob('*') if p.is_file()]
  require(all(not p.is_symlink() and p.name.casefold()!='status.ndjson' for p in files),
          'unexpected file in frame fixture')
  inputs=[(p.relative_to(state).as_posix(),sha256(p)) for p in files]
  fixture_hash=hash_bytes(json.dumps(sorted(inputs)).encode()).hexdigest()
  require(fixture_hash==case['fixture_sha256'],f'{name}: fixture SHA-256 is {fixture_hash}')
  args+=contract_render_args(case,base)
  script=state/'events.json'
  script.write_text(json.dumps(dict(events=events)),encoding='utf-8')
  args+=['--script',str(script)]
 elif flow_at is None:
  args+=['--snap',str(base)+'.png','--tree',str(base)+'.json']
 else:
  if picker_flow:
   # Opening the picker refreshes runner discovery. These headers pass the Windows
   # presence check and contain no executable code. The flow never submits a question.
   bin_dir=state/'bin'
   bin_dir.mkdir()
   for program in ('claude','codex','opencode'):
    (bin_dir/f'{program}.exe').write_bytes(b'MZ'+bytes(58)+(64).to_bytes(4,'little')+b'PE\0\0')
   env['PATH']=os.pathsep.join((str(bin_dir),tool_path))
   # Start from a different model and effort so a no-op Apply cannot pass.
   prefs_file=state/'local/ui.json'
   prefs=json.loads(prefs_file.read_text(encoding='utf-8'))
   prefs.update(ask_models={'Claude Sonnet':'claude-opus-5-5'},
                ask_meeting_thinking='low',ask_chat_thinking='low')
   prefs_file.write_text(json.dumps(prefs),encoding='utf-8')
  flow_tree=state/'flow-tree.json'
  args+=['--fps',str(VIDEO_FPS),'--tree',str(flow_tree)]
  if video is not None:
   length=['--duration','16'] if video_frames is None else ['--frames',str(video_frames)]
   args+=['--video',str(video),*length,'--pointer']
 if events and contract is None:
  script=state/'events.json';script.write_text(json.dumps(dict(events=events+[dict(t=max(e['t'] for e in events)+1,type='mark',name='end')])),encoding='utf-8')
  args+=['--script',str(script),'--at','mark:end' if flow_at is None else str(flow_at)]
 hidden={'creationflags':getattr(subprocess,'CREATE_NO_WINDOW',0)}
 if os.name=='nt':
  startup=subprocess.STARTUPINFO()
  startup.dwFlags|=subprocess.STARTF_USESHOWWINDOW
  startup.wShowWindow=subprocess.SW_HIDE
  hidden['startupinfo']=startup
 with (state/'render.log').open('w') as log:
  result=subprocess.run(args,cwd=ROOT,env=env,stdout=log,stderr=log,
                        timeout=480 if video is not None else 180,**hidden)
 if result.returncode:
  log=(state/'render.log').read_text(encoding='utf-8',errors='replace')
  if contract is None and allow_missing_scene and result.returncode==2 and any(
      line.startswith(f'no scene {json.dumps(scene)}; scenes: ') for line in log.splitlines()):
   return None
  raise RuntimeError((base.name,log[-2000:]))
 if contract is not None:
  artifacts={}
  for key,filename in OUTPUTS.items():
   path=base/filename
   require(not path.is_symlink() and path.is_file(),f'missing artifact {filename}')
   artifacts[key]=sha256(path)
  receipt=dict(contract,returncode=result.returncode,artifacts=artifacts)
  assert_composed(base,receipt)
  manifest=base/'manifest.json'
  manifest.write_text(json.dumps(receipt,indent=2)+'\n',encoding='utf-8')
  return base.name
 if flow_at is not None:
  return json.loads(flow_tree.read_text(encoding='utf-8-sig'))
 assert base.with_suffix('.png').is_file(),base
 tree=json.loads(base.with_suffix('.json').read_text(encoding='utf-8-sig'))
 assert not tree['warnings'],(base.name,tree['warnings'])
 if name=='notes-input-refusal':
  expected='This often means you need to sign in again.' if picture_phase=='before' else 'Restore the original notes receipt'
  assert any(expected in (e.get('text') or '') and e['rect'][1]+e['rect'][3]<=height for e in tree['elements']),(base.name,expected)
 if name=='notes-capture-refusal':
  expected='Summary queued' if picture_phase=='before' else 'recording state files'
  assert any(expected in (e.get('text') or '') and e['rect'][1]+e['rect'][3]<=height for e in tree['elements']),(base.name,expected)
 if name in ('notes-routing-wait', 'notes-routing-wait-list'):
  expected='Notes files need attention' if picture_phase=='before' else 'Waiting for the transcript'
  elements=tree['elements']
  if name=='notes-routing-wait-list':
   row=next(e['path'] for e in elements if e.get('key')=='meeting-row-1793955600000-1')
   elements=[e for e in elements if e['path'].startswith(row+'/')]
  assert any(expected in (e.get('text') or '') and e['rect'][1]+e['rect'][3]<=height for e in elements),(base.name,expected)
 if scene == 'settings-general':
  name_field = next(element for element in tree['elements'] if element.get('key') == 'notes-name')
  name_height = name_field['rect'][3]
  assert name_height == 28, f"{base.name}: Your name height {name_height:g}, expected 28"
 if name.startswith('meeting-lift-after'):
  elements={e['key']:e for e in tree['elements'] if e.get('key')}
  assert 'meeting-people' not in elements,base.name
  for key in ('meeting-view','meeting-facts','meeting-status','ask-pill'):
   x,y,w,h=elements[key]['rect']
   assert w>0 and h>0 and x>=0 and x+w<=width and y>=0 and y+h<=height,(base.name,key)
  if width==390:
   assert elements['ask-input']['rect'][2]>=92.0,base.name
  assert elements['meeting-source-pt-0-1']['opacity']==int(name.endswith('-time')),base.name
  assert 'help-hint-model-tip' not in elements,base.name
  # Engine status shows before the status control opens (was only inside it before S4).
  assert 'meeting-engine-status' in elements,base.name
 if name.startswith('meeting-refine-p6-') and name.endswith('-after'):
  rects={e['key']:e['rect'] for e in tree['elements'] if e.get('key')}
  if width>=1334:
   strip,main,tasks=rects['meeting-grid-strip'],rects['meeting-main'],rects['meeting-tasks-column']
   numbers=dict(strip=strip[2],column=main[2],gap=tasks[0]-(main[0]+main[2]),tasks=tasks[2],header=rects['meeting-header'][2],ask=rects['ask-pill'][2],fade=rects['meeting-scroll-fade'][3]+rects['ask-overlay'][3])
   print(base.name,numbers,flush=True)
   assert numbers==dict(strip=44,column=620,gap=36,tasks=290,header=620,ask=620,fade=150),(base.name,numbers)
  else:
   # 1024 keeps the strip and the notes column; the tasks sit under the notes, not beside them.
   assert ('meeting-grid' in rects)==(width==1024) and 'meeting-tasks-column' not in rects,base.name
  for key,(x,y,w,h) in rects.items():
   if key.startswith('meeting-'):assert x>=0 and x+w<=width,(base.name,key,x,w)
 if name.startswith('meeting-refine-p8-') and name.endswith('-after'):
  rects={e['key']:e['rect'] for e in tree['elements'] if e.get('key')}
  # Nothing of the meeting page runs past the window, on either side.
  for key,(x,y,w,h) in rects.items():
   if key.startswith(('meeting-','more-meeting-')):assert x>=0 and x+w<=width,(base.name,key,x,w)
  facts=('meeting-view','meeting-facts','meeting-title')
  assert all(key in rects for key in facts),(base.name,[key for key in facts if key not in rects])
  assert 'meeting-people' not in rects,base.name
  assert any(key.startswith('more-meeting-') and key.endswith('-button') for key in rects),base.name
  numbers=dict(title=rects['meeting-title'][:4],header=rects['meeting-header'][:4],view=rects['meeting-view'][:4])
  if width==390:
   assert rects['meeting-facts'][1]<rects['meeting-view'][1],(base.name,numbers)
   assert 'meeting-sections-slot' in rects,base.name
   print(base.name,numbers,flush=True)
  if width==1024:
   main,strip=rects['meeting-main'],rects['meeting-grid-strip']
   numbers=dict(strip=strip[2],column=main[2],header=(rects['meeting-header'][0]-main[0],rects['meeting-header'][2]))
   print(base.name,numbers,flush=True)
   assert numbers==dict(strip=44,column=620,header=(0,620)),(base.name,numbers)
   assert 'meeting-tasks-column' not in rects,base.name
 if scene.startswith('settings-engine'):
  keys={n.get('key') for n in tree['elements']}
  need={'engine-unused','engine-worker-threads-input','engine-transcription-save','engine-model-te-input','engine-model-hi-value','engine-notes-writer-status','engine-notes-writer-change','engine-notes-model-status','engine-step-models-save','engine-step-tasks-switch','engine-step-comparison-switch','engine-import-button','engine-prompt-notes-input','engine-prompt-notes-reset','engine-prompt-translation-reset'}
  assert 'engine-model-hi-input' not in keys,'A routed language must be read only'
  text=[n.get('text','') for n in tree['elements']]
  assert text.count('You can save these choices for later. The built-in engine does not use them yet.')==1
  assert not any('Default value' in t or ' ? valid' in t or ' ? not set' in t for t in text)
  paths={n.get('key'):n.get('path','') for n in tree['elements']}
  rects={n.get('key'):n.get('rect') for n in tree['elements']}
  end=rects['engine-import'];assert end[1]+end[3]<=height,(base.name,'The Engine tab runs past the render',end,height)
  assert 'notes-model-card' in paths.get('engine-notes-model-status',''),'The Summary model status must sit inside its card'
  if scene=='settings-engine-notes-error':assert 'notes-model-card' in paths.get('engine-notes-error',''),'A failed Summary model save must show its error in the card'
  assert need<=keys,(base.name,sorted(need-keys))
 if scene=='people-suggestion':
  elements=tree['elements']
  assert any(n.get('text')=='Suggested: Our team' for n in elements), 'Suggestion missing'
  assert any(n.get('key')=='person-confirm-jamie' for n in elements), 'Confirm missing'
 if name=='people-pane':
  assert any(n.get('key')=='people-panel' for n in tree['elements']), 'Person pane missing'
 if name in PICKER_ALIASES and _PICKER_CTX is not None:
  assert_picker_tree(name,tree,base)
 print(base.name,flush=True)
 return os.path.relpath(base.with_suffix('.png'), ROOT)

def tap(key,t=.3):return dict(type='tap',key=key,t=t)
# Narrow windows keep the settings search in a closed drawer; the shortcut opens it at any width.
OPEN_SETTINGS_SEARCH=dict(type='key',name='f',cmd=True,t=.2)

# PR 696 pilot: the Ask picker levels as opt-in aliases (B1 agents, B2 models, B3 effort).
# All three render the long-standing executable scene 'ask-picker', which exists on both
# pinned trees, driven by tap events through the production transitions; never new scenes.
# They stay out of the default batch and are only selectable through an explicit --only.
# A temporary initial probe (deleted afterwards, never uploaded) recognizes the legacy
# flat menu versus the hierarchical picker; the layout is never inferred from a branch.
PICKER_ALIASES=('ask-picker-agents','ask-picker-models','ask-picker-effort')
PICKER_SCENE='ask-picker'
PICKER_AGENT_KEY='ask-model-picker-agent-Claude Code'
PICKER_MODEL0_KEY='ask-model-picker-model-0'
PICKER_MODEL0_TEXT='Sonnet 5.5'
PICKER_MODELS_HEADING='Claude Code models'
PICKER_EFFORT_HEADING='Effort for Sonnet 5.5'
PICKER_THINKING_KEYS=('ask-model-picker-thinking-Low','ask-model-picker-thinking-Medium','ask-model-picker-thinking-High')
PICKER_JOBS=[('ask-picker-agents',PICKER_SCENE,1280,'dark',900,None),('ask-picker-models',PICKER_SCENE,1280,'dark',900,None),('ask-picker-effort',PICKER_SCENE,1280,'dark',900,None)]
_PICKER_CTX=None

SETUP_SCENES=[('hex-setup','settings-hex-setup'),('hex-installing','settings-hex-installing'),('hex-install-failed','settings-hex-install-failed'),('hex-installed','settings-hex-installed'),('hex-start-failed','settings-hex-start-failed'),('hex-meetings-off','settings-hex-meetings-off'),('hex-meetings-enable','settings-hex-meetings-enable')]
EXPANDED_SCENES=[('updates-available','updates-ready',None),('updates-checking','updates-checking',None),('hex-scrolled','settings-hex-expanded',[dict(type='wheel',x=340,y=500,dy=1200,t=.3)]),('recording-expanded','settings-recording-expanded',None),('summaries-expanded','settings-summaries-expanded',None),('helpers-expanded','settings-helpers-expanded',None),('speech-expanded','settings-speech-expanded',None),('privacy-expanded','settings-privacy',[tap('notes-privacy-details')]),('diagnostics-expanded','settings-diagnostics',None),('sync-expanded','settings-sync-expanded',None),('people-editor','people-team-editor',[tap('team-advanced')]),('connected-apps-expanded','settings-mcp-mixed',[tap('connect-Claude Code')]),('people-pane','people-our-team',[tap('person-open-alex chen')])]
MCP_SEARCH_QUERIES=('MCP','connect','Claude','Codex','Cursor','OpenCode')
HIDDEN_SEARCH_QUERIES=('Sync','Connected apps')
CLOUD_ASK_JOBS=[('cloud-ask','settings-cloud-ask',1280,'dark',1400,None),('cloud-ask-label','cloud-ask-answer',1280,'dark',900,[tap('ask-endpoint-details')])]
# The legacy search proof keeps its original viewport and recorded interaction.
SETTINGS_SEARCH_EVENTS=json.loads((ROOT/'tools/ui-scripts/settings-search.json').read_text())['events'][:-1]
EXTRA_PICTURE_JOBS=[
 ('project-overview','project-overview',1320,'light',900,None),
 ('project-tasks','project-tasks',1320,'light',900,None),
 ('project-meetings','project-meetings',1320,'light',900,None),
 ('project-long-name','project-long-name',390,'light',900,None),
 ('home-quiet','home-quiet',1280,'light',900,None),
 ('sidebar-chats-empty','sidebar-chats-empty',1320,'light',900,None),
 ('sidebar-chats-full','sidebar-chats-full',1320,'light',900,None),
 ('chat-open','chat-open',1320,'light',900,None),
 ('people-suggestion','people-suggestion',1280,'dark',1800,None),
 ('search','settings-search',1280,'light',800,SETTINGS_SEARCH_EVENTS),
]
LEGACY_SEARCH_MAPPING=json.loads((ROOT/'tools/ui-fixtures/settings-search-map.json').read_text(encoding='utf-8'))
LEGACY_SEARCH_NAMES=[f'legacy-search-{index:02d}' for index in range(len(LEGACY_SEARCH_MAPPING))]

def unavailable_setting(item,channel):
 return item['home'] is None or (channel=='stable' and item['key']=='features.other_devices')

def legacy_search_events(item,channel):
 events=[OPEN_SETTINGS_SEARCH,dict(type='type',text=item['key'],t=.4)]
 if not unavailable_setting(item,channel):
  events.append(dict(type='key',name='Enter',t=1.))
 return events

def verify_legacy_search(item,channel,elements):
 key=item['key']
 if unavailable_setting(item,channel):
  assert any(n.get('path','').endswith('/hex-filter/value/input') and n.get('text')==key for n in elements),key
  assert not any((n.get('key') or '').startswith('find-setting-') for n in elements),key
  assert any(f'No setting matches "{key}"' in (n.get('text') or '') for n in elements),key
  return
 page=item['home'].split(' / ')[0]
 title_key='people-title' if page=='People' else 'settings-title'
 assert any(n.get('key')==title_key and n.get('text')==page for n in elements),(key,page)
 if page=='People':
  assert any(n.get('key')=='team-editor' for n in elements),key
 target=next((n for n in elements if n.get('key')==item['target']),None)
 assert target is not None,(key,item['target'])
 x,y,w,h=target['rect']
 assert w>0 and h>0 and x<1280 and x+w>0 and y<900 and y+h>0,(key,target['rect'])

RESERVED_PICTURES=(
 [entry[0] for entry in SETUP_SCENES+EXPANDED_SCENES+PICKER_JOBS+CLOUD_ASK_JOBS+EXTRA_PICTURE_JOBS]
 + ['mcp-search-'+query for query in MCP_SEARCH_QUERIES]
 + [prefix+query for prefix in ('hidden-search-','hidden-finder-') for query in HIDDEN_SEARCH_QUERIES]
 + LEGACY_SEARCH_NAMES
)
PAGES=load_render_pages(ROOT/'tools/render-pages')

def _probe_picker_tree(events):
 global OUT,STATE
 keep=OUT,STATE
 tmp=Path(tempfile.mkdtemp(prefix='sidenote-picker-probe-',dir=ROOT))
 try:
  OUT=tmp;STATE=tmp/'state'
  if render(('__picker_probe__',PICKER_SCENE,1320,'dark',900,events),True) is None:
   raise RuntimeError('picker probe: scene '+PICKER_SCENE+' is missing from this executable')
  return json.loads((tmp/'settings-__picker_probe__-1320-dark.json').read_text(encoding='utf-8-sig'))
 finally:
  OUT,STATE=keep
  shutil.rmtree(tmp,ignore_errors=True)

def _probe_picker_layout():
 tree=_probe_picker_tree(None)
 keys={e.get('key') for e in tree['elements'] if e.get('key')}
 texts=[e.get('text','') for e in tree['elements']]
 agent=any(k.startswith('ask-model-picker-agent-') for k in keys)
 legacy=any(k.startswith('ask-model-picker-model-"') for k in keys) or 'Thinking effort' in texts
 if agent and not legacy:return 'hierarchical'
 if legacy and not agent:return 'legacy'
 raise RuntimeError('picker probe: unknown picker layout, neither agent rows nor flat model rows')

def _verify_picker_models_route():
 # Check the expected model-0 row text on the Models page before any B3 event uses its index.
 tree=_probe_picker_tree([tap(PICKER_AGENT_KEY,.3)])
 texts=[e.get('text','') for e in tree['elements']]
 keys={e.get('key') for e in tree['elements'] if e.get('key')}
 if PICKER_MODELS_HEADING not in texts:raise RuntimeError('picker B2 route: missing '+PICKER_MODELS_HEADING)
 if PICKER_MODEL0_KEY not in keys:raise RuntimeError('picker B3 route: missing '+PICKER_MODEL0_KEY)
 if PICKER_MODEL0_TEXT not in texts:raise RuntimeError('picker B3 route: expected model row '+PICKER_MODEL0_TEXT)
 print('picker route verified: '+PICKER_MODELS_HEADING+', model 0 '+PICKER_MODEL0_TEXT+' (claude-sonnet-5-5)',flush=True)

def _picker_events(alias):
 if alias=='ask-picker-agents':return None
 if alias=='ask-picker-models':return [tap(PICKER_AGENT_KEY,.3)]
 if alias=='ask-picker-effort':return [tap(PICKER_AGENT_KEY,.3),tap(PICKER_MODEL0_KEY,.9)]
 raise AssertionError(alias)

VIDEO_FPS=30


def lane_video_frames(events):
 times=[event.get('t') if isinstance(event,dict) else None for event in events]
 if any(type(t) not in (int,float) or not 0<=t<float('inf') for t in times):
  raise ValueError('event times must be finite and nonnegative')
 last=max(times)
 # Rune encodes frame zero first. Leave at least one second after the final event.
 if last>20-1-1/VIDEO_FPS:
  raise ValueError('final event leaves less than one second in a 20-second video')
 return max(5*VIDEO_FPS,math.ceil(last*VIDEO_FPS)+VIDEO_FPS+1)


def load_video_flows(builtin, directory):
 entries=list(builtin.items())
 for path in sorted(directory.glob('*.json')):
  flows=json.loads(path.read_text(encoding='utf-8'),object_pairs_hook=unique_names)
  for name,flow in flows.items():
   scene,width,theme,height,events=flow
   if not (render_name(name) and render_name(scene) and theme in ('light','dark')
           and type(width) is int and width>0 and type(height) is int and height>0
           and isinstance(events,list) and events):
    raise ValueError(f'{path.name}: invalid video flow {name!r}')
   try:
    lane_video_frames(events)
   except ValueError as error:
    raise ValueError(f'{path.name}: video flow {name!r}: {error}') from error
   entries.append((name,tuple(flow)))
 return unique_names(entries,ignore_case=True)


VIDEO_FLOWS=load_video_flows({
 'ask-picker-flow':('ask',1320,'light',900,[
  tap('ask-input',.5),tap('ask-options',1.2),tap('ask-options-model',2),
  tap(PICKER_AGENT_KEY,3),tap(PICKER_MODEL0_KEY,5),tap(PICKER_THINKING_KEYS[-1],7),
  # Reopen the picker after the recorded interval to inspect the committed choice.
  tap('ask-input',10.2),tap('ask-options',11),tap('ask-options-model',12),
  tap(PICKER_AGENT_KEY,13),tap(PICKER_MODEL0_KEY,14),
 ]),
},ROOT/'tools/render-flows')


def assert_video_picker_tree(stage,tree):
 if tree['warnings']:
  raise RuntimeError(f'Ask picker video {stage}: tree has key warnings')
 elements=[e for e in tree['elements'] if not e.get('exiting')]
 texts={e.get('text') for e in elements}
 by_key={e.get('key'):e for e in elements}
 if stage=='models':
  model=by_key.get(PICKER_MODEL0_KEY,{})
  if (PICKER_MODELS_HEADING not in texts or model.get('label')!=PICKER_MODEL0_TEXT
      or model.get('itemSelected')):
   raise RuntimeError(f'Ask picker video: expected {PICKER_MODEL0_TEXT} as the first unselected Claude Code model')
 elif stage=='applied-model':
  row=by_key.get('ask-options-model')
  label=f'Claude Code · {PICKER_MODEL0_TEXT}'
  if not row or not any(e.get('key')=='description' and e.get('text')==label
                        and e['path'].startswith(row['path']+'/') for e in elements):
   raise RuntimeError(f'Ask picker video: expected applied model {label}')
 else:
  expected=PICKER_THINKING_KEYS[0 if stage=='effort' else -1]
  selected=[e['key'] for e in elements
            if e.get('key') in PICKER_THINKING_KEYS and e.get('itemSelected') is True]
  if PICKER_EFFORT_HEADING not in texts or selected!=[expected]:
   level=expected.rsplit('-',1)[-1]
   raise RuntimeError(f'Ask picker video {stage}: expected {PICKER_EFFORT_HEADING}, with only {level} selected')


def probe_video(path,width,height):
 size=path.stat().st_size if path.is_file() else 0
 if not size:
  raise ValueError(f'{path.name}: video is missing or empty')
 probe=subprocess.run([
  'ffprobe','-v','error','-select_streams','v:0','-show_entries',
  'format=duration:stream=width,height','-of','json',str(path),
 ],capture_output=True,text=True,check=True,timeout=30,
   creationflags=getattr(subprocess,'CREATE_NO_WINDOW',0))
 metadata=json.loads(probe.stdout)
 duration=float(metadata.get('format',{}).get('duration','nan'))
 if not 5<=duration<=20:
  raise ValueError(f'{path.name}: duration {duration:g}s outside 5–20 seconds')
 streams=metadata.get('streams',[])
 if len(streams)!=1 or (streams[0].get('width'),streams[0].get('height'))!=(width,height):
  raise ValueError(f'{path.name}: expected video frame size {width}x{height}')
 return {'name':path.name,'bytes':size,'duration':duration}


def self_test_render_catalogs():
 from unittest import TestCase
 from unittest.mock import patch
 case=TestCase()
 settings={item['key']:item for item in LEGACY_SEARCH_MAPPING}
 case.assertEqual(len(settings),49)
 for channel,missing in [('stable',11),('dev',10)]:
  case.assertEqual(sum(unavailable_setting(item,channel) for item in settings.values()),missing)
 for key in ('dictation.shortcut','features.other_devices'):
  item=settings[key]
  empty=[dict(path='/hex-filter/value/input',text=key),dict(text=f'No setting matches "{key}". Try a shorter word.')]
  verify_legacy_search(item,'stable',empty)
  for invalid in (empty[:1],empty[1:],empty+[dict(key='find-setting-'+item['target'])]):
   with case.assertRaises(AssertionError):
    verify_legacy_search(item,'stable',invalid)
 case.assertEqual(legacy_search_events(settings['features.other_devices'],'dev')[-1]['name'],'Enter')
 case.assertEqual(legacy_search_events(settings['dictation.shortcut'],'dev')[-1]['type'],'type')
 with tempfile.TemporaryDirectory(prefix='sidenote-catalog-check-') as temp:
  root=Path(temp)
  page_dir,flow_dir=root/'pages',root/'flows'
  page_dir.mkdir()
  flow_dir.mkdir()
  page_file=page_dir/'lane-pages.json'
  for source,message in (
   ('[["hex-setup","list",900]]','duplicate render name: hex-setup'),
   ('[["Appearance","list",900]]','duplicate render name: Appearance'),
   ('{}',r'lane-pages\.json: expected a render page array'),
   ('""',r'lane-pages\.json: expected a render page array'),
   ('[["lane-page","list"]]',r'lane-pages\.json: invalid render page row 1'),
   ('[["lane-page","list",true]]',r'lane-pages\.json: invalid render page row 1'),
  ):
   page_file.write_text(source,encoding='utf-8')
   with case.assertRaisesRegex(ValueError,message):
    load_render_pages(page_dir)
  flow_file=flow_dir/'lane-flows.json'
  picker={'ask-picker-flow':VIDEO_FLOWS['ask-picker-flow']}
  late=('ask',1320,'light',900,[tap('ask-input',18)])
  flow_file.write_text(json.dumps({'Ask-Picker-Flow':late}),encoding='utf-8')
  with case.assertRaisesRegex(ValueError,'duplicate render name: Ask-Picker-Flow'):
   load_video_flows(picker,flow_dir)
  for time,message in (
   (19,'final event leaves less than one second'),
   (20,'final event leaves less than one second'),
   (-1,'event times must be finite and nonnegative'),
   (float('inf'),'event times must be finite and nonnegative'),
   (float('nan'),'event times must be finite and nonnegative'),
   ('invalid','event times must be finite and nonnegative'),
  ):
   flow=(*late[:4],[tap('ask-input',time)])
   flow_file.write_text(json.dumps({'lane-late':flow}),encoding='utf-8')
   with case.assertRaisesRegex(ValueError,message):
    load_video_flows(picker,flow_dir)
  flow_file.write_text(json.dumps({'lane-late':late}),encoding='utf-8')
  flows=load_video_flows(picker,flow_dir)
  calls,checkpoints=[],[]

  def record(job, **options):
   calls.append((job,options))
   if options.get('video'):
    options['video'].write_bytes(b'synthetic video')
   return {}

  with patch.dict(globals(), VIDEO_FLOWS=flows, OUT=root/'out', render=record,
                  probe_video=lambda path,*_: {'name':path.name},
                  assert_video_picker_tree=lambda stage,_: checkpoints.append(stage)):
   render_video_flow('lane-late')
   job,options=calls.pop()
   assert job==('lane-late',*late) and options['video_frames']==571 and options['flow_at']==19
   assert not checkpoints and (OUT/'lane-late.mp4').is_file()
   render_video_flow('ask-picker-flow')
   assert checkpoints==['models','effort','applied-model','applied-effort']
   assert [options['flow_at'] for _,options in calls]==[4,6,11.5,15]
   assert all(options['picker_flow'] and 'video_frames' not in options for _,options in calls)
   assert [bool(options['video']) for _,options in calls]==[False,False,False,True]
 print('PASS: render catalogs reject conflicting aliases, malformed rows and invalid video times')


def self_test_video():
 from unittest.mock import patch
 self_test_render_catalogs()
 with tempfile.TemporaryDirectory(prefix='sidenote-video-check-') as temp:
  video=Path(temp)/'test.mp4'
  video.write_bytes(b'fixture')
  for duration in ('4.99','20.01'):
   metadata={'format':{'duration':duration},'streams':[{'width':1320,'height':900}]}
   with patch.object(subprocess,'run',return_value=subprocess.CompletedProcess([],0,json.dumps(metadata))):
    try:
     probe_video(video,1320,900)
    except ValueError as error:
     if 'outside 5–20 seconds' not in str(error):
      raise
    else:
     raise RuntimeError(f'accepted out-of-range video duration {duration}s')
 print('PASS: rejected video durations below 5 and above 20 seconds')
 model_row={'key':'ask-options-model','path':'options/$ask-options-model'}
 description={'key':'description','path':model_row['path']+'/0/$description'}
 for stage,good,bad,message in (
  ('applied-model',[model_row,dict(description,text='Claude Code · Sonnet 5.5')],
   [model_row,dict(description,text='Claude Code · Opus 5.5')],'expected applied model'),
  ('applied-effort',[{'text':PICKER_EFFORT_HEADING},{'key':PICKER_THINKING_KEYS[-1],'itemSelected':True}],
   [{'text':PICKER_EFFORT_HEADING},{'key':PICKER_THINKING_KEYS[0],'itemSelected':True}],'only High selected'),
 ):
  assert_video_picker_tree(stage,{'warnings':[],'elements':good})
  try:
   assert_video_picker_tree(stage,{'warnings':[],'elements':bad})
  except RuntimeError as error:
   if message not in str(error):
    raise
  else:
   raise RuntimeError(f'accepted incorrect picker state at {stage}')
 print('PASS: rejected incorrect applied Ask model and effort')


def render_video_flow(name):
 global STATE
 scene,width,theme,height,events=VIDEO_FLOWS[name]
 with tempfile.TemporaryDirectory(prefix='sidenote-flow-render-') as temp:
  STATE=Path(temp)/'state'
  video=Path(temp)/f'{name}.mp4'
  if name=='ask-picker-flow':
   for stage,at in (('models',4),('effort',6),('applied-model',11.5),('applied-effort',15)):
    checkpoint=render((f'{name}-{stage}',scene,width,theme,height,events),flow_at=at,
                      video=video if stage=='applied-effort' else None,picker_flow=True)
    assert_video_picker_tree(stage,checkpoint)
  else:
   frames=lane_video_frames(events)
   render((name,scene,width,theme,height,events),flow_at=(frames-1)/VIDEO_FPS,
          video=video,video_frames=frames)
  receipt=probe_video(video,width,height)
  OUT.mkdir(parents=True,exist_ok=True)
  shutil.move(video,OUT/video.name)
 print(json.dumps(receipt),flush=True)


def assert_picker_tree(name,tree,base):
 layout,phase=_PICKER_CTX['layout'],_PICKER_CTX['phase']
 bykey={e.get('key'):e for e in tree['elements'] if e.get('key')}
 keys=set(bykey)
 texts=[e.get('text','') for e in tree['elements']]
 quoted=any(k.startswith('ask-model-picker-model-"') for k in keys)
 agents=any(k.startswith('ask-model-picker-agent-') for k in keys)
 if layout=='legacy':
  if phase!='before':raise RuntimeError(f'{base.name}: after requires the hierarchical picker, this base is legacy')
  if agents:raise RuntimeError(f'{base.name}: unexpected agent rows in the legacy before equivalent')
  if not quoted:raise RuntimeError(f'{base.name}: legacy before equivalent lost its flat model rows')
  return
 if quoted:raise RuntimeError(f'{base.name}: legacy flat rows on a hierarchical picker')
 if name=='ask-picker-agents':
  need={'ask-model-picker-default','ask-model-picker-agent-Claude Code','ask-model-picker-agent-Codex','ask-model-picker-agent-OpenCode','ask-model-picker-agent-Local'}
  if not need<=keys:raise RuntimeError(f'{base.name}: missing agent rows {sorted(need-keys)}')
 elif name=='ask-picker-models':
  if PICKER_MODELS_HEADING not in texts:raise RuntimeError(f'{base.name}: missing {PICKER_MODELS_HEADING}')
  if PICKER_MODEL0_KEY not in keys:raise RuntimeError(f'{base.name}: missing {PICKER_MODEL0_KEY}')
  if PICKER_MODEL0_TEXT not in texts:raise RuntimeError(f'{base.name}: missing model row {PICKER_MODEL0_TEXT}')
 elif name=='ask-picker-effort':
  if PICKER_EFFORT_HEADING not in texts:raise RuntimeError(f'{base.name}: missing {PICKER_EFFORT_HEADING}')
  checked=[k for k in PICKER_THINKING_KEYS if bykey.get(k,{}).get('itemSelected') is True]
  if len(checked)!=1:raise RuntimeError(f'{base.name}: effort checked rows {checked}')
  print(f'{base.name}: effort checked '+checked[0].rsplit('-',1)[-1],flush=True)
 else:raise AssertionError(name)

def meeting_lift(phase, output, exe):
 global OUT, STATE, EXE
 OUT=output.resolve()
 OUT.mkdir(parents=True,exist_ok=True)
 if exe:
  EXE=exe.resolve()
 with tempfile.TemporaryDirectory(prefix='sidenote-meeting-render-') as state:
  STATE=Path(state)
  for width in (1334,390):
   for theme in ('light','dark'):
    render((f'meeting-lift-{phase}','screens-summary',width,theme,900,None))
  if phase=='after':
   for suffix,event in (
    ('status',tap('meeting-status')),
    ('time',dict(type='move',key='meeting-point-text-pt-0-1',t=.3)),
   ):
    render((f'meeting-lift-{phase}-{suffix}','screens-summary',1334,'dark',900,[event]))


def refine_p1(phase, output, exe):
 global OUT, STATE, EXE
 OUT = output.resolve()
 OUT.mkdir(parents=True, exist_ok=True)
 if exe:
  EXE = exe.resolve()
 with tempfile.TemporaryDirectory(prefix='sidenote-refine-render-') as state:
  STATE = Path(state)
  for width, theme in ((1334, 'dark'), (1334, 'light'), (390, 'dark')):
   events = None
   if width == 1334 and theme == 'dark':
    events = [dict(type='move', key='meeting-point-text-pt-0-1', t=.3)]
   render((f'meeting-refine-{phase}', 'screens-summary', width, theme, 900, events))
  for name, scene in (('tasks', 'tasks'), ('memory', 'memory'), ('diary', 'diary'), ('general', 'settings-general')):
   for width in (1280, 390):
    render((f'refine-{phase}-{name}', scene, width, 'dark', 900, None))


def refine_p3(phase, output, exe):
 global OUT, STATE, EXE
 OUT = output.resolve()
 OUT.mkdir(parents=True, exist_ok=True)
 if exe:
  EXE = exe.resolve()
 with tempfile.TemporaryDirectory(prefix='sidenote-meta-render-') as state:
  STATE = Path(state)
  for width, theme in ((1334, 'dark'), (1334, 'light'), (390, 'dark')):
   render((f'meeting-refine-p3-meta-{phase}', 'screens-summary', width, theme, 900, None))
   render((f'meeting-refine-p3-popover-{phase}', 'screens-summary', width, theme, 900, [tap('meeting-status')]))
  if phase == 'after':
   for project in ('confirmed', 'unassigned'):
    render((f'meeting-refine-p3-{project}-{phase}', 'screens-summary', 1334, 'dark', 900, None))


def refine_p4(phase, output, exe):
 global OUT, STATE, EXE
 OUT = output.resolve()
 OUT.mkdir(parents=True, exist_ok=True)
 if exe:
  EXE = exe.resolve()
 with tempfile.TemporaryDirectory(prefix='sidenote-notes-render-') as state:
  STATE = Path(state)
  for width, theme in ((1334, 'dark'), (1334, 'light'), (390, 'dark')):
   render((f'meeting-refine-p4-notes-{phase}', 'screens-summary', width, theme, 900, None))
  hover = [dict(type='move', key='meeting-point-text-pt-0-1', t=.3)]
  render((f'meeting-refine-p4-hover-{phase}', 'screens-summary', 1334, 'dark', 900, hover))


def refine_p5(phase, output, exe):
 global OUT, STATE, EXE
 OUT = output.resolve()
 OUT.mkdir(parents=True, exist_ok=True)
 if exe:
  EXE = exe.resolve()
 with tempfile.TemporaryDirectory(prefix='sidenote-tasks-render-') as state:
  STATE = Path(state)
  for width, theme in ((1334, 'dark'), (1334, 'light'), (390, 'dark')):
   # Normal, then with the failed-sort notice under the Tasks label.
   for scene in ('clean', 'retry'):
    # At 390 the tasks sit below the notes, so the picture is taller.
    render((f'meeting-refine-p5-{scene}-{phase}', 'screens-summary', width, theme, 2400 if width == 390 else 900, None))


def refine_p6(phase, output, exe):
 global OUT, STATE, EXE
 OUT = output.resolve()
 OUT.mkdir(parents=True, exist_ok=True)
 if exe:
  EXE = exe.resolve()
 with tempfile.TemporaryDirectory(prefix='sidenote-grid-render-') as state:
  STATE = Path(state)
  # The grid at three desktop and phone sizes, and 1024 where the tasks sit under the notes.
  # "banner" is a bordered notes banner under the last row. Tall renders show the stacked tasks.
  for scene in ('clean', 'banner'):
   for width, theme, height in ((1334, 'dark', 900), (1334, 'light', 900), (390, 'dark', 2400), (1024, 'dark', 1600)):
    render((f'meeting-refine-p6-{scene}-{phase}', 'screens-summary', width, theme, height, None))


def refine_p7(phase, output, exe):
 global OUT, STATE, EXE
 OUT = output.resolve()
 OUT.mkdir(parents=True, exist_ok=True)
 if exe:
  EXE = exe.resolve()
 with tempfile.TemporaryDirectory(prefix='sidenote-recording-render-') as state:
  STATE = Path(state)
  for width, theme in ((1334, 'dark'), (1334, 'light'), (390, 'dark')):
   # The meeting open while it records, then after a pause.
   for scene in ('recording', 'paused'):
    render((f'meeting-refine-p7-{scene}-{phase}', f'screens-{scene}', width, theme, 900, None))


def refine_p8(phase, output, exe):
 global OUT, STATE, EXE
 OUT = output.resolve()
 OUT.mkdir(parents=True, exist_ok=True)
 if exe:
  EXE = exe.resolve()
 with tempfile.TemporaryDirectory(prefix='sidenote-narrow-render-') as state:
  STATE = Path(state)
  # The narrow layouts: the phone, then 1024 where the tasks sit under the notes. "clean" has no
  # failed job, "retry" has the tasks notice, "recording-clean" is the meeting while it records.
  for scene, kind in (('clean', 'screens-summary'), ('retry', 'screens-summary'), ('recording-clean', 'screens-recording')):
   for width, theme, height in ((390, 'dark', 2400), (390, 'light', 2400), (1024, 'dark', 1600)):
    render((f'meeting-refine-p8-{scene}-{phase}', kind, width, theme, height, None))


def refine_p8_pages(output, exe):
 global OUT, STATE, EXE
 OUT = output.resolve()
 OUT.mkdir(parents=True, exist_ok=True)
 if exe:
  EXE = exe.resolve()
 with tempfile.TemporaryDirectory(prefix='sidenote-pages-render-') as state:
  STATE = Path(state)
  # Pages that share the type roles and the switch the meeting page work changed, and the older
  # tabbed meeting layout, which has its own header.
  for width in (1280, 390):
   for name, scene in (('people-team', 'people-our-team'), ('people-external', 'people-external'), ('companies', 'company-overview'), ('board', 'tasks-v2-board')):
    render((f'refine-p8-{name}', scene, width, 'dark', 900, None))
   for scene in ('clean', 'retry'):
    render((f'meeting-refine-p8-tabs-{scene}-pages', 'screens-summary', width, 'dark', 1600 if width == 390 else 900, None))


def review_jobs(jobs, *, exact=False):
 if exact:
  yield from jobs
  return
 # Use the established desktop and narrow heights, including tall Engine scenes.
 variants={(job[0],job[2]):job for job in jobs}
 defaults={job[0]:job for job in jobs}
 for name,default in defaults.items():
  for width,reference in ((1320,1280),(360,390)):
   _,scene,_,_,height,events=variants.get((name,reference),default)
   for theme in ('dark','light'):
    yield (name,scene,width,theme,height,events)


def render_outcome(job,allow_missing_scene=False,picture_phase=None):
 try:
  return render(job,allow_missing_scene,picture_phase=picture_phase),None
 except Exception as error:
  detail=' '.join(str(error).split())
  message=type(error).__name__+((': '+detail) if detail else '')
  return None,(job[0],message)


def render_contract(screen, output, *, validate_only=False):
 contract=load_contract(FRAME_CONTRACTS[screen])
 if validate_only:
  print(f"PASS: {len(contract['cases'])} {screen} frame cases validated")
  return
 exe_hash=sha256(EXE)
 output.mkdir(parents=True,exist_ok=True)
 run_dir=Path(tempfile.mkdtemp(prefix=f'{screen}-',dir=output))
 cases=contract['cases']
 jobs=[(f"{c['state']}-{c['scale']:g}x",c['scene'],c['size'][0],c['theme'],
        c['size'][1],c['events']) for c in cases]
 manifests=[]
 for job,case in zip(review_jobs(jobs,exact=True),cases):
  identity=dict(screen=screen,contract_version=contract['version'],contract_sha256=contract['sha256'],
                executable_sha256=exe_hash,case=case)
  name=render(job,contract=identity,run_dir=run_dir)
  manifests.append(f'{name}/manifest.json')
 require(sha256(EXE)==exe_hash,'render executable changed during the run')
 (run_dir/'manifest.json').write_text(json.dumps(manifests,indent=2)+'\n',encoding='utf-8')
 print(f'PASS: {len(manifests)} composed frames in {run_dir}',flush=True)


def main():
 global OUT, STATE, EXE, _PICKER_CTX
 parser=argparse.ArgumentParser();parser.add_argument('--cloud-ask',action='store_true');parser.add_argument('--quick',action='store_true');parser.add_argument('--only');parser.add_argument('--search-keys',action='store_true')
 parser.add_argument('--review-pictures',action='store_true',help='render the named pages at 1320 and 360 pixels in both themes')
 parser.add_argument('--validate-only',action='store_true',help='validate --only or --video-flow and exit')
 parser.add_argument('--allow-missing-scenes',action='store_true',help='record scenes absent from the base executable')
 parser.add_argument('--picker-phase',choices=('before','after'),default=None,help='before or after pictures for picker aliases and notes input refusal')
 parser.add_argument('--channel', choices=('stable','dev'), default='dev')
 modes=parser.add_mutually_exclusive_group()
 modes.add_argument('--contract',choices=FRAME_CONTRACTS,help='render composed frames. '+VISIBILITY_SCOPE)
 modes.add_argument('--video-flow',choices=VIDEO_FLOWS,help='render a scripted synthetic flow as MP4')
 modes.add_argument('--self-test-video',action='store_true',help='check video duration and picker assertions without rendering')
 modes.add_argument('--meeting-lift',choices=['before','after'])
 modes.add_argument('--refine-p1',choices=['before','after'])
 modes.add_argument('--refine-p3',choices=['before','after'])
 modes.add_argument('--refine-p4',choices=['before','after'])
 modes.add_argument('--refine-p5',choices=['before','after'])
 modes.add_argument('--refine-p6',choices=['before','after'])
 modes.add_argument('--refine-p7',choices=['before','after'])
 modes.add_argument('--refine-p8',choices=['before','after'])
 modes.add_argument('--refine-p8-pages',action='store_true')
 parser.add_argument('--output',type=Path,default=OUT)
 parser.add_argument('--exe',type=Path)
 args=parser.parse_args()
 if args.self_test_video:
  return self_test_video()
 if args.contract:
  if args.allow_missing_scenes or args.only or args.review_pictures or args.picker_phase or args.quick or args.search_keys or args.cloud_ask:
   parser.error('--contract cannot be combined with picture selection or --allow-missing-scenes')
  if args.exe:
   EXE=args.exe.resolve()
  try:
   return render_contract(args.contract,args.output.resolve(),validate_only=args.validate_only)
  except (KeyError, OSError, RuntimeError, TypeError, ValueError) as error:
   parser.exit(1,f'{error}\n')
 if args.video_flow:
  if args.only or args.review_pictures or args.allow_missing_scenes:
   parser.error('--video-flow is separate from picture rendering')
  if args.validate_only:
   print(f'PASS: validated video flow {args.video_flow}')
   return
  OUT=args.output.resolve()
  if args.exe:
   EXE=args.exe.resolve()
  try:
   return render_video_flow(args.video_flow)
  except ValueError as error:
   parser.exit(1,f'{error}\n')
 if (args.review_pictures or args.validate_only) and not args.only:
  parser.error('--review-pictures and --validate-only require --only')
 if args.allow_missing_scenes and not args.review_pictures:
  parser.error('--allow-missing-scenes requires --review-pictures')
 if args.meeting_lift:
  return meeting_lift(args.meeting_lift,args.output,args.exe)
 if args.refine_p1:
  return refine_p1(args.refine_p1,args.output,args.exe)
 if args.refine_p3:
  return refine_p3(args.refine_p3,args.output,args.exe)
 if args.refine_p4:
  return refine_p4(args.refine_p4,args.output,args.exe)
 if args.refine_p5:
  return refine_p5(args.refine_p5,args.output,args.exe)
 if args.refine_p6:
  return refine_p6(args.refine_p6,args.output,args.exe)
 if args.refine_p7:
  return refine_p7(args.refine_p7,args.output,args.exe)
 if args.refine_p8:
  return refine_p8(args.refine_p8,args.output,args.exe)
 if args.refine_p8_pages:
  return refine_p8_pages(args.output,args.exe)
 OUT=args.output.resolve()
 if args.exe:
  EXE=args.exe.resolve()
 jobs=[]
 # Lane pages are opt-in so the release Settings batch keeps its original scope.
 pages=PAGES if args.only else SETTINGS_PAGES
 for theme in ('dark','light'):
  for width in (1280,390):
   for name,scene in SETUP_SCENES:
    jobs.append((name,scene,width,theme,900,None))
   for name,scene,height in pages:
    if args.channel=='stable' and name in ('sync','connected-apps'):continue
    # The narrow Engine tab is longer than the wide one; the render checks that nothing is cut off.
    jobs.append((name,scene,width,theme,7600 if width==390 and scene.startswith('settings-engine') else height,None))
   for name,scene,events in EXPANDED_SCENES:
    if args.channel=='stable' and name in ('sync-expanded','connected-apps-expanded'):continue
    jobs.append((name,scene,width,theme,2200 if 'expanded' in name or 'editor' in name else 900,events))
 jobs.extend(EXTRA_PICTURE_JOBS)
 mcp_scene='settings-general' if args.channel=='stable' else 'settings-mcp-mixed'
 for query in MCP_SEARCH_QUERIES:
  jobs.append(('mcp-search-'+query,mcp_scene,1280,'light',1200,[OPEN_SETTINGS_SEARCH,dict(type='type',text=query,t=.4)]))
 if args.channel=='stable':
  for query in HIDDEN_SEARCH_QUERIES:
   typed=dict(type='type',text=query,t=.4)
   jobs.append(('hidden-search-'+query,'settings-general',1280,'light',900,[OPEN_SETTINGS_SEARCH,typed]))
   jobs.append(('hidden-finder-'+query,'settings-general',1280,'light',900,[dict(type='key',name='k',cmd=True,t=.2),typed]))
 if args.cloud_ask:
  jobs=CLOUD_ASK_JOBS
 if args.search_keys:
  mapping=LEGACY_SEARCH_MAPPING
  jobs=[(name,'settings-search',1280,'light',900,legacy_search_events(item,args.channel)) for name,item in zip(LEGACY_SEARCH_NAMES,mapping)]
 if args.quick:jobs=[j for j in jobs if j[0] in ('updates','hex-dictation','meetings-recording') and j[2]==1280 and j[3]=='dark']
 if args.only:
  selected={name.strip() for name in args.only.split(',')}
  universe={job[0] for job in jobs}|{job[0] for job in PICKER_JOBS}
  if not selected <= universe:
   parser.error('unknown name in --only; choose from: '+', '.join(sorted(universe)))
  jobs=[job for job in jobs if job[0] in selected]+[job for job in PICKER_JOBS if job[0] in selected]
  job_keys={(name.casefold(),width,theme) for name,_,width,theme,_,_ in jobs}
  if len(job_keys)!=len(jobs):
   parser.error('duplicate render page name for the same width and theme')
  if any(job[0] in PICKER_ALIASES for job in jobs) and not args.validate_only:
   if args.picker_phase is None:
    parser.error('--picker-phase before|after is required to render the picker aliases')
   layout=_probe_picker_layout()
   if layout=='legacy' and args.picker_phase=='after':
    raise RuntimeError('picker after requires the hierarchical picker; this base is legacy')
   if layout=='hierarchical':
    _verify_picker_models_route()
   else:
    for alias in PICKER_ALIASES:
     if alias in selected:print(f'{alias}: legacy flat picker is the before equivalent for all three aliases',flush=True)
   _PICKER_CTX=dict(layout=layout,phase=args.picker_phase)
   jobs=[(n,s,w,t,h,(_picker_events(n) if layout=='hierarchical' else None) if n in PICKER_ALIASES else e) for n,s,w,t,h,e in jobs]
 if args.review_pictures:
  jobs=list(review_jobs(jobs))
 if args.validate_only:
  for name,_,width,theme,_,_ in jobs:
   print(f'{name} {width}px {theme}')
  print('PASS: render page names validated')
  return
 OUT.mkdir(parents=True,exist_ok=True)
 if args.review_pictures:
  with tempfile.TemporaryDirectory(prefix='sidenote-review-render-') as state:
   STATE=Path(state)
   with ThreadPoolExecutor(max_workers=2) as pool:
    outcomes=list(pool.map(lambda job: render_outcome(job,args.allow_missing_scenes,picture_phase=args.picker_phase),jobs))
 else:
  with ThreadPoolExecutor(max_workers=2) as pool:outcomes=list(pool.map(render_outcome,jobs))
 paths=[path for path,_ in outcomes]
 failures=[failure for _,failure in outcomes if failure]
 (OUT/'failures.txt').write_text(''.join(f'{name}: {message}\n' for name,message in failures),encoding='utf-8')
 if args.review_pictures and args.allow_missing_scenes:
  missing={job[0] for job,(path,failure) in zip(jobs,outcomes) if path is None and failure is None}
  if any(path and job[0] in missing for job,(path,_) in zip(jobs,outcomes)):
   raise RuntimeError('Base scene availability differed across picture variants')
  (OUT/'missing-scenes.txt').write_text(','.join(sorted(missing)),encoding='utf-8')
  for name in sorted(missing):
   print(f'{name}: new in this PR, no before')
 paths=[path for path in paths if path is not None]
 if failures:parser.exit(1)
 for name in ('updates','hex-dictation','meetings-recording'):
  source=OUT/f'settings-{name}-1280-dark.png'
  if source.exists():shutil.copyfile(source,OUT/f'{name}-1280-dark.png')
 (OUT/('cloud-ask-render-manifest.json' if args.cloud_ask else 'search-render-manifest.json' if args.search_keys else 'render-manifest.json')).write_text(json.dumps(paths,indent=2)+'\n',encoding='utf-8')
 if args.cloud_ask:
  for name,required in [('cloud-ask',('ask-connection-url','ask-connection-model','ask-connection-key','ask-connection-consent')),('cloud-ask-label',('ask-endpoint-label','ask-endpoint-timing'))]:
   source=(OUT/f'settings-{name}-1280-dark.json').read_text(encoding='utf-8-sig')
   assert 'synthetic-render-only-key' not in source,'Secure key appeared in render tree'
   elements=json.loads(source)['elements']
   keys={e.get('key') for e in elements}
   assert set(required)<=keys,(name,set(required)-keys)
  print('PASS: Ask connection controls, endpoint/model label, timing and key redaction in isolated dark renders',flush=True)
 if args.search_keys:
  for i,item in enumerate(mapping):
   tree=json.loads((OUT/f'settings-legacy-search-{i:02}-1280-light.json').read_text(encoding='utf-8-sig'))
   verify_legacy_search(item,args.channel,tree['elements'])
  print(f'PASS: verified {len(mapping)} legacy searches against visible destinations or explicit no-match results',flush=True)
 print(f'PASS: {len(paths)} isolated renders',flush=True)
if __name__=='__main__':main()
