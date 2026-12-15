"""Invented memory records and real pending proposals for the native review harness."""
import json
from datetime import datetime, timedelta
from pathlib import Path
from prepare_check_fixture import sources_fp, proposal_id


def prepare(root, count=1, empty=False, *, now=None):
    root=Path(root)
    meetings=root/'memory-meetings'
    if now is None:
        now=datetime.now().astimezone()
    for i,title in enumerate(['Workshop planning','Atlas review']):
        folder=meetings/f'180000000000{i}-1'
        folder.mkdir(parents=True,exist_ok=True)
        (folder/'english-summary.json').write_text(json.dumps(dict(schema=2,title=title,people=['Alex Chen','Morgan Lee'],context=['Discuss an invented workshop demo.'],todo=[])))
        (folder/'manifest.json').write_text(json.dumps(dict(status='complete',created_at_ms=int((now-timedelta(days=1-i)).timestamp()*1000),duration_ms=1800000)))
    path=root/'memory/records.json'
    if path.exists():return meetings
    path.parent.mkdir(parents=True,exist_ok=True)
    stamp=(now-timedelta(hours=2)).isoformat()
    sources=[dict(type='meeting',reference='[[1800000000000-1@00:05]]')]
    texts=['The demo is on Thursday.','Use a paper prototype for the demo.','Alex sends the sample pack.','The venue reply is still open.','Review the printed samples on Thursday.']
    records=[]
    for i in range(0 if empty else 27):
        records.append(dict(id=f'memory-{i}',type=['decision','project','commitment','question','story'][i%5],text=texts[i] if i<len(texts) else f'Workshop reference {i+1}: keep the approved paper sample.',project='Northwind Field Guide',people=['Alex Chen'],sources=sources,first_seen=stamp,last_confirmed=None,status='active',basis='source_supported',supersedes=None,updated_at=stamp,source_fingerprint=sources_fp(sources),source_fingerprints=[sources_fp(sources)]))
    proposals=[]
    for i in range(0 if empty else count):
        target=records[i]
        suggestion='The demo is on Friday.' if i==0 else f'Workshop decision {i+1}: use the revised sample.'
        pr=dict(id='',op='supersede',target_id=target['id'],text=suggestion,record_type=target['type'],project=target['project'],people=target['people'],sources=[dict(type='meeting',reference='[[1800000000001-1@00:05]]')],rationale='The latest meeting changed this plan. Both source meetings are shown below.',target_updated_at=stamp)
        pr['id']=proposal_id(pr)
        proposals.append(dict(pr,status='pending',created_at=stamp,decided_at=None))
    events=[] if empty else [dict(record_id='memory-1',operation='confirm',at=stamp,proposal_id=None)]
    path.write_text(json.dumps(dict(schema_version=1,records=records,proposals=proposals,events=events,migration=dict(version=1,source_path='synthetic',fingerprint='synthetic',accepted_at=stamp)),indent=2))
    return meetings


BUSY_PEOPLE=['Alex Chen','Morgan Lee','Dana Ortiz','Jamie Park','Leo Park','Maya Patel','Jordan Reed','Priya Nair','Sam Whitaker','Tara Singh']
BUSY_TYPES=['person','project','decision','commitment','question','story']
BUSY_PROJECTS=['Northwind Field Guide','Northwind Atlas']
BUSY_TITLES=['Workshop planning','Atlas review','Sample pack check','Venue reply review','Prototype walkthrough','Partner review','Hiring plan review','Pricing review','Field guide check-in','Delivery planning']
BUSY_LONG_TITLE='Planning the spring Northwind workshop, partner review, delivery timeline and follow-up decisions'
BUSY_LONG_CLAIM='Northwind Field Guide sample 1 agreed that Alex Chen will coordinate the paper prototype, the marked copy, the venue reply and the partner review pack for Thursday, and Morgan Lee will confirm the final printed samples before the workshop demo begins.'


def _busy_text(kind,n,person,project):
    return {
        'person':f'{person} owns the {project} sample register for item {n} and reviews it each Friday.',
        'project':f'{project} workshop item {n} uses the paper prototype for the partner review.',
        'decision':f'The team chose the paper prototype for sample {n} after comparing the printed copies.',
        'commitment':f'{person} will send the {project} sample pack for item {n} by Thursday afternoon.',
        'question':f'Who confirms the venue reply for {project} workshop item {n} before printing?',
        'story':f'The sample room story for item {n}: {person} kept the marked copy for the review.',
    }[kind]


def prepare_busy(root, *, now=None):
    root=Path(root)
    meetings=root/'memory-busy-meetings'
    if now is None:
        now=datetime.now().astimezone()
    meeting_ids=[];stamps=[]
    for i in range(20):
        at=now-timedelta(days=2*i)
        ident=f"{int(at.timestamp()*1000)}-1"
        meeting_ids.append(ident);stamps.append(at)
        folder=meetings/ident
        folder.mkdir(parents=True,exist_ok=True)
        title=BUSY_LONG_TITLE if i==0 else f'{BUSY_TITLES[i%len(BUSY_TITLES)]} {i+1}'
        people=[BUSY_PEOPLE[i%10],BUSY_PEOPLE[(i+3)%10]]
        (folder/'english-summary.json').write_text(json.dumps(dict(schema=2,title=title,people=people,context=['Discuss an invented workshop demo.'],todo=[])))
        (folder/'manifest.json').write_text(json.dumps(dict(status='complete',created_at_ms=int(at.timestamp()*1000),duration_ms=1800000)))
    path=root/'memory/records.json'
    if path.exists():return meetings
    path.parent.mkdir(parents=True,exist_ok=True)
    stamp=now.isoformat()
    records=[]
    for i in range(140):
        kind=BUSY_TYPES[i%6];stamp_i=stamps[i%20].isoformat()
        sources=[dict(type='meeting',reference=f"[[{meeting_ids[i%20]}@{(i%60):02d}:00]]")]
        text=BUSY_LONG_CLAIM if i==0 else _busy_text(kind,i+1,BUSY_PEOPLE[i%10],BUSY_PROJECTS[i%2])
        records.append(dict(id=f'memory-busy-{i}',type=kind,text=text,project=BUSY_PROJECTS[i%2],people=[BUSY_PEOPLE[i%10]] if i%3==0 else [BUSY_PEOPLE[i%10],BUSY_PEOPLE[(i+1)%10]],sources=sources,first_seen=stamp_i,last_confirmed=None,status='active',basis='source_supported',supersedes=None,updated_at=stamp_i,source_fingerprint=sources_fp(sources),source_fingerprints=[sources_fp(sources)]))
    proposals=[]
    for i in range(240):
        stamp_i=stamps[i%20].isoformat();mid=meeting_ids[(i+5)%20]
        if i<6:
            target=records[i]
            sources=[dict(type='meeting',reference=f'[[{mid}@{(i%60):02d}:00]]')]
            pr=dict(id='',op='supersede',target_id=target['id'],text=f'Revised sample {i+1}: use the updated paper copy for the partner review.',record_type=target['type'],project=target['project'],people=target['people'],sources=sources,rationale='The latest invented meeting changed this plan. Both source meetings are shown below.',target_updated_at=target['updated_at'])
        else:
            kind=BUSY_TYPES[i%6];project=BUSY_PROJECTS[i%2];person=BUSY_PEOPLE[i%10]
            reference=f'[[{mid}]]' if i<11 else f'[[{mid}@{(i%60):02d}:00]]'
            pr=dict(id='',op='add',target_id=None,text=f'Waiting sample {i+1}: '+_busy_text(kind,i+1,person,project),record_type=kind,project=project,people=[person],sources=[dict(type='meeting',reference=reference)],rationale='Invented busy-fixture proposal for owner review from the latest meeting.',target_updated_at=None)
        pr['id']=proposal_id(pr)
        proposals.append(dict(pr,status='pending',created_at=stamp_i,decided_at=None))
    path.write_text(json.dumps(dict(schema_version=1,records=records,proposals=proposals,events=[],migration=dict(version=1,source_path='synthetic-busy',fingerprint='synthetic-busy',accepted_at=stamp)),indent=2))
    return meetings
