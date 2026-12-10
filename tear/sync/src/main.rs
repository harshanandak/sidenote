//! Tear model: two devices, each with a real `sidenote_sync::store::Store`
//! (SQLite + Automerge), editing the shared "tasks" domain and exchanging
//! history through the trusted `export`/`import` path, with reopen.
//!
//! The domain root is created once on device 0 and imported by device 1 before
//! any action, as `model.rs` requires ("Create each domain root once").

use std::collections::BTreeSet;
use std::path::PathBuf;

use automerge::{ROOT, ReadDoc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sidenote_sync::{model, store::Store};
use tear_host::{
    Choice, ErasedTest, Failure, Host, HostCtx, Hosts, Sent, Test, TestInfo, World, serve_tests,
};

const DOC: &str = "tasks";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Act {
    Create { dev: u8, n: u8 },
    Put { dev: u8, n: u8, owner: u8 },
    Sync { from: u8, to: u8 },
    Reopen { dev: u8 },
}

fn task(dev: u8, n: u8) -> String {
    format!("t{dev}-{n}")
}

pub struct SyncApp {
    _dir: tempfile::TempDir,
    paths: [PathBuf; 2],
    stores: [Option<Store>; 2],
}

fn actor(dev: u8) -> Vec<u8> {
    vec![b'D', dev]
}

fn tasks_of(store: &Store) -> anyhow::Result<Vec<String>> {
    let doc = store.load(DOC)?;
    let Some((_, objects)) = doc.get(ROOT, "objects")? else {
        return Ok(Vec::new());
    };
    Ok(doc.keys(&objects).collect())
}

fn heads_match(store: &Store) -> anyhow::Result<bool> {
    let mut stored = store.heads(DOC)?;
    let mut loaded = store.load(DOC)?.get_heads();
    stored.sort();
    loaded.sort();
    Ok(stored == loaded)
}

impl SyncApp {
    fn open(ctx: &HostCtx) -> Result<Self, Failure> {
        let fail = |e: String| Failure::assert("open", e);
        let dir = tempfile::Builder::new()
            .prefix("sync-")
            .tempdir_in(&ctx.data_dir)
            .or_else(|_| tempfile::tempdir())
            .map_err(|e| fail(e.to_string()))?;
        let paths = [0u8, 1].map(|d| {
            let sub = dir.path().join(format!("dev{d}"));
            std::fs::create_dir_all(&sub).ok();
            sub.join("sync.sqlite")
        });
        let open =
            |d: u8| Store::open(&paths[d as usize], &actor(d)).map_err(|e| fail(format!("{e:#}")));
        let mut app = SyncApp {
            stores: [Some(open(0)?), Some(open(1)?)],
            paths,
            _dir: dir,
        };
        app.store(0)
            .edit(DOC, |d| model::create(d, "seed", "seed"))
            .map_err(|e| fail(format!("seed: {e:#}")))?;
        app.sync(0, 1)
            .map_err(|e| fail(format!("seed sync: {e:#}")))?;
        Ok(app)
    }

    fn store(&mut self, dev: u8) -> &mut Store {
        self.stores[dev as usize].as_mut().expect("store open")
    }

    fn sync(&mut self, from: u8, to: u8) -> anyhow::Result<()> {
        let have = self.store(to).heads(DOC)?;
        let changes = self.store(from).export(DOC, &have)?;
        self.store(to).import(DOC, changes)
    }

    fn apply(&mut self, action: Act) -> Value {
        let outcome: anyhow::Result<Value> = (|| match action {
            Act::Create { dev, n } => {
                self.store(dev)
                    .edit(DOC, |d| model::create(d, &task(dev, n), "title"))?;
                Ok(json!({}))
            }
            Act::Put { dev, n, owner } => {
                let value = format!("o{owner}");
                self.store(dev).edit(DOC, |d| {
                    model::put(d, &task(n / 10, n % 10), "owner", &value)
                })?;
                Ok(json!({}))
            }
            Act::Sync { from, to } => {
                self.sync(from, to)?;
                Ok(json!({ "tasks": tasks_of(self.store(to))? }))
            }
            Act::Reopen { dev } => {
                self.stores[dev as usize] = None;
                self.stores[dev as usize] =
                    Some(Store::open(&self.paths[dev as usize], &actor(dev))?);
                Ok(json!({ "tasks": tasks_of(self.store(dev))? }))
            }
        })();
        match outcome {
            Ok(mut v) => {
                v["result"] = json!("ok");
                v
            }
            Err(e) => json!({ "result": "err", "error": format!("{e:#}") }),
        }
    }
}

pub struct SyncHost;

impl Host for SyncHost {
    type App = SyncApp;
    type Action = Act;
    type Reply = Value;
    type Snap = Value;

    fn open(&self, ctx: &HostCtx) -> Result<SyncApp, Failure> {
        SyncApp::open(ctx)
    }

    fn act(&self, app: &mut SyncApp, action: Act, _ctx: &HostCtx) -> Result<Value, Failure> {
        Ok(app.apply(action))
    }

    fn observe(&self, app: &SyncApp, _ctx: &HostCtx) -> Option<Value> {
        let per: Vec<Value> = app
            .stores
            .iter()
            .map(|s| match s.as_ref().map(tasks_of) {
                Some(Ok(t)) => json!(t),
                _ => json!(null),
            })
            .collect();
        Some(json!({ "tasks": per }))
    }
}

/// Which tasks each device should hold, encoded as `dev*10+n`.
#[derive(Clone, Debug, Serialize)]
pub struct SyncState {
    known: [BTreeSet<u8>; 2],
    created: [u8; 2],
}

pub struct ConvergeTest;

fn expected_names(set: &BTreeSet<u8>) -> Vec<String> {
    let mut names: Vec<String> = set.iter().map(|k| task(k / 10, k % 10)).collect();
    names.push("seed".to_owned());
    names.sort();
    names
}

impl Test for ConvergeTest {
    type State = SyncState;
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "sync-store-converge".to_owned(),
            description: Some(
                "Two real sync Stores create/edit tasks, exchange history via export/import and \
                 reopen; no task is ever lost and stored heads match the loaded history"
                    .to_owned(),
            ),
            max_steps: Some(14),
            bug: None,
            services: None,
            hosts: vec!["sync".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("sync", SyncHost)
    }

    fn state(&self) -> SyncState {
        SyncState {
            known: [BTreeSet::new(), BTreeSet::new()],
            created: [0, 0],
        }
    }

    fn choices(&self, w: &World<'_, SyncState>) -> Vec<Choice<Act>> {
        let mut choices = Vec::new();
        for dev in 0u8..2 {
            if w.state.created[dev as usize] < 4 {
                choices.push(
                    Choice::exact(Act::Create {
                        dev,
                        n: w.state.created[dev as usize],
                    })
                    .weight(2),
                );
            }
            if let Some(&k) = w.state.known[dev as usize].iter().next_back() {
                choices.push(Choice::exact(Act::Put {
                    dev,
                    n: k,
                    owner: dev,
                }));
            }
            choices.push(
                Choice::exact(Act::Sync {
                    from: dev,
                    to: 1 - dev,
                })
                .weight(3),
            );
            choices.push(Choice::exact(Act::Reopen { dev }));
        }
        choices
    }

    fn act(&self, w: &mut World<'_, SyncState>, action: Act) -> Result<(), Failure> {
        w.send("sync", action);
        Ok(())
    }

    fn reply(
        &self,
        w: &mut World<'_, SyncState>,
        sent: &Sent,
        reply: Value,
    ) -> Result<(), Failure> {
        let action: Act = sent
            .decode()
            .map_err(|e| Failure::assert("decode", e.to_string()))?;
        let ok = reply["result"] == "ok";
        match action {
            Act::Create { dev, n } => {
                tear_host::expect_eq!("create-ok", reply.clone(), json!({ "result": "ok" }));
                w.state.created[dev as usize] = n + 1;
                w.state.known[dev as usize].insert(dev * 10 + n);
            }
            Act::Put { .. } => {
                tear_host::expect_eq!("put-ok", reply.clone(), json!({ "result": "ok" }));
            }
            Act::Sync { from, to } => {
                if !ok {
                    return Err(Failure::assert("sync-ok", reply.to_string()));
                }
                let expect: BTreeSet<u8> = w.state.known[from as usize]
                    .union(&w.state.known[to as usize])
                    .copied()
                    .collect();
                w.state.known[to as usize] = expect.clone();
                tear_host::expect_eq!(
                    "sync-keeps-every-task",
                    reply["tasks"].clone(),
                    json!(expected_names(&expect))
                );
            }
            Act::Reopen { dev } => {
                if !ok {
                    return Err(Failure::assert("reopen-ok", reply.to_string()));
                }
                tear_host::expect_eq!(
                    "reopen-keeps-every-task",
                    reply["tasks"].clone(),
                    json!(expected_names(&w.state.known[dev as usize]))
                );
            }
        }
        Ok(())
    }

    fn check(&self, w: &World<'_, SyncState>) -> Result<(), Failure> {
        let app = w.app::<SyncApp>("sync");
        for (dev, store) in app.stores.iter().enumerate() {
            if let Some(store) = store {
                let same = heads_match(store).map_err(|e| {
                    Failure::assert("stored-heads-match-history", format!("dev{dev}: {e:#}"))
                })?;
                tear_host::expect_eq!("stored-heads-match-history", same, true);
            }
        }
        Ok(())
    }
}

fn main() {
    let tests: Vec<Box<dyn ErasedTest>> = vec![Box::new(ConvergeTest)];
    if let Err(err) = serve_tests(tests) {
        eprintln!("sidenote-tear-sync: {err}");
        std::process::exit(1);
    }
}
