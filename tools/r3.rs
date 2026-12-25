#[test]
#[ignore]
fn tenwh_probe_r3() {
    use super::{Event, live, refresh};
    use sidenote::core::file_reads::R3;
    use crate::bench_alloc::r3_bytes;
    crate::test_paths::isolate();
    seed(178, 28000);
    let id = "1700000000000-1";
    let path = core::meetings_dir().join(id).join("english-transcript.md");
    for (hits,n) in [(1usize,1200),(5,1200),(20,1200),(100,1200),(1,6100),(5,6100),(20,6100)] {
        let mut text = String::new();
        for i in 0..n {
            let t = i * 3600 / n;
            let who = if i < hits { "Speaker" } else { "Narrator" };
            text.push_str(&format!("[00:{:02}:{:02}] {who} (English): We should review the next delivery together.\n",t/60,t%60));
        }
        fs::write(&path, text).unwrap();
        let meetings = core::scan().0;
        assert_eq!(meetings.len(),178);
        recognition(&meetings);
        let mut cases = vec!["speaker","refresh","changed","combined"];
        if n==6100 || hits==100 {cases=vec!["speaker","refresh"];} else if hits==20 { cases.extend(["select","snapshot","list","live","unselected","recording_refresh"]); }
        for case in cases {
            let mut s = meetings_state(0);
            s.meetings=meetings.clone();
            s.refresh_list();
            s.selected=Some(id.into());
            assert_eq!(s.current().unwrap().lines.iter().filter(|l|l.who=="Speaker").count(),hits);
            if case=="unselected" {s.selected=None;}
            if case=="list" {s.search.text="]".into();}
            for delay in [0,5] {
                for _ in 0..3 {
                    if case=="select" {s.selected=None;}
                    if matches!(case,"live"|"recording_refresh") {
                        s.live=Some(live::Live::with_session(core::meeting_parts::Meeting {
                            id:"1700000000999-1".into(), ..Default::default()
                        }));
                    }
                    let options=s.refresh_options();
                    let event=matches!(case,"refresh"|"changed"|"combined"|"unselected"|"recording_refresh").then(||{
                        let data=Box::new(refresh::Data::read(options));
                        if case=="changed" {s.meetings.pop();}
                        Event::Refreshed(refresh::Result {options, generation:super::mutation_generation(),data:Some(data)})
                    });
                    let hub=refresh::HubResult{generation:super::mutation_generation(),options,read_seq:0,graph:Some(s.graph.clone()),orgs:None,chats:None};
                    R3.with(|v|v.set((delay,0,0)));
                    let bytes=r3_bytes();
                    let start=Instant::now();
                    match case {
                        "speaker"=>s.refresh_speaker_suggestions(),
                        "select"=>s.select(id,&mut rune::Tx::default()),
                        "snapshot"=>s.capture_launch_snapshot(),
                        "list"=>s.refresh_list(),
                        "live"=>{s.live_tick();},
                        "combined"=>{s.apply_event(event.unwrap());s.apply_hub_result(hub);s.refresh_speaker_suggestions();},
                        _=>s.apply_event(event.unwrap()),
                    }
                    let ms=start.elapsed().as_secs_f64()*1000.;
                    let allocated=r3_bytes()-bytes;
                    let (_,files,dirs)=R3.with(|v|v.replace((-1,0,0)));
                    assert_eq!(s.meetings.len(),178);
                    if case=="speaker" {assert!(files>0);}
                    println!("R3DATA {case}-{n} {hits} {delay} {ms:.5} {allocated} {files} {dirs}");
                }
            }
        }
    }
}
