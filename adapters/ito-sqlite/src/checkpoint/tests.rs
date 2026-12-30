//! Exercise task reconstruction, identity transfer and picker accounting
//! against the complete migrated schema.

mod baseline;
mod completion;
mod handoff;
mod interrupted;
mod motion;
mod progress;
mod retention;
mod retirement;

use super::{record, scope};
use crate::{
    OpenMode, Result, StoreError,
    checkpoint::{baseline::load, restart},
    commit, open, projection,
};
use ito_domain::{
    Binding, BindingId, CheckpointSerial, Generation, InstanceEpoch, SharingInterval,
    SharingSample, SharingStats, Task, TaskId,
};
use ito_ports::{
    checkpoint::{Capture, Checkpoint, DriverFormat},
    store::{CommitPlan, History, ProfileId, StoreEpoch},
};

use rusqlite::Connection;

struct Fixture {
    db: Connection,
    history: History,
}

impl Fixture {
    fn setup(rows: &str) -> Result<Self> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        let history = History {
            profile: ProfileId::new(1).expect("profile"),
            epoch: StoreEpoch::new(1).expect("epoch"),
        };
        let tx = db.transaction()?;
        let History { profile, epoch } = history;
        open::activate(&tx, OpenMode::Create { profile, epoch }, 0)?;
        tx.execute_batch(rows)?;
        tx.execute_batch("INSERT INTO task_metainfo(task_id,origin) VALUES(1,'absent');")?;
        tx.commit()?;
        Ok(Self { db, history })
    }

    fn running() -> Result<Self> {
        let fixture = Self::setup(include_str!(
            "../control/tests/fixtures/pending_selection.sql"
        ))?;
        fixture.db.execute_batch(
            "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
             VALUES(1,4,7,'select','applied',8,1);
             UPDATE selection_heads SET confirmed_version=1,pending_version=NULL,confirmations=1;
             UPDATE tasks SET revision=5,updated_seq=5;
             UPDATE event_cursor SET high_water=5,retained_after=5;",
        )?;
        Ok(fixture)
    }

    fn new() -> Result<Self> {
        let fixture = Self::running()?;
        fixture.db.execute_batch(
            "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state)
             VALUES(1,4,7,'pause','applied');
             UPDATE tasks SET control_version=3,revision=7,updated_seq=7,
                             desired='paused',pause_requests=1,pause_changes=1;
             UPDATE bindings SET paused=1;
             UPDATE event_cursor SET high_water=7,retained_after=7;",
        )?;
        Ok(fixture)
    }

    fn task(&self) -> Result<Task> {
        projection::task(&self.db, TaskId::new(1).expect("task"))?.ok_or(StoreError::Corrupt)
    }

    fn baseline(&self) -> Result<Option<SharingStats>> {
        Ok(load(&self.db, self.history, &self.task()?)?.map(|prior| prior.stats().clone()))
    }

    fn seal(&self, serial: u64) -> Result<Checkpoint> {
        self.seal_verified(serial, vec![true, false, false])
    }

    fn seal_verified(&self, serial: u64, verified: Vec<bool>) -> Result<Checkpoint> {
        let task = self.task()?;
        let group = scope::current(&self.db, self.history, &task)?;
        let start = SharingSample {
            binding: group.binding,
            monotonic_ms: 0,
            downloaded_bytes: 0,
            uploaded_bytes: 0,
        };
        let previous = match self.baseline()? {
            Some(prior) if prior.last_sample().binding == group.binding => prior,
            Some(prior) => prior.restart_with_gap(start.clone()).expect("new writer"),
            None => SharingStats::new(start.clone()),
        };
        let stats = previous
            .observe(
                SharingSample {
                    monotonic_ms: serial,
                    downloaded_bytes: serial,
                    ..start
                },
                SharingInterval::Inactive,
            )
            .expect("advance");
        let snapshot = Checkpoint::new(
            CheckpointSerial::new(serial).expect("serial"),
            group.binding,
            group.choice,
            Capture {
                format: DriverFormat::new("fixture/1").expect("driver format"),
                verified,
                downloaded_bytes: serial,
                uploaded_bytes: 0,
                active_ms: 0,
                needs_recheck: false,
            },
            ito_ports::checkpoint::MeterBaseline::Open(stats),
        )
        .expect("capture");
        record::save(
            &self.db,
            self.history,
            task.download(),
            &snapshot,
            &group.base,
            &group.payloads,
        )?;
        let plan = CommitPlan::checkpoint(&task, snapshot.clone()).expect("checkpoint");
        commit::checkpoint(&self.db, &plan)?;
        Ok(snapshot)
    }

    fn plan(&self, previous: &Checkpoint) -> Result<(Binding, CommitPlan)> {
        let mut attempt = previous.binding().attempt;
        attempt.execution = self.task()?.execution();
        attempt.execution.id = restart::next_execution(&self.db, self.history)?;
        let generation = attempt.execution.generation.get() + 1;
        attempt.execution.generation = Generation::new(generation).expect("next generation");
        attempt.execution.session.epoch = InstanceEpoch::new(generation + 5).expect("new epoch");
        let plan = CommitPlan::restart(&self.task()?, previous, attempt).expect("restart");
        let binding = Binding {
            id: BindingId::new(attempt.execution.id.get()).expect("replacement"),
            attempt,
        };
        Ok((binding, plan))
    }

    fn grant(&self, previous: &Checkpoint) -> Result<Binding> {
        let (binding, plan) = self.plan(previous)?;
        commit::restart(&self.db, &plan)?;
        Ok(binding)
    }

    fn handoff(&self, previous: &Checkpoint) -> Result<Binding> {
        let binding = self.grant(previous)?;
        self.bind(binding)?;
        Ok(binding)
    }

    fn bind(&self, binding: Binding) -> Result<()> {
        let bound = CommitPlan::bind(&self.task()?, binding).expect("bound");
        commit::transition(&self.db, &bound, None)?;
        commit::control_reply(&self.db, &self.task()?, binding, true)
    }

    fn replace(&self) -> Result<()> {
        self.request_replacement()?;
        self.confirm()
    }

    fn request_replacement(&self) -> Result<()> {
        self.request_choice(false)
    }

    fn request_choice(&self, keep_first: bool) -> Result<()> {
        let task = self.task()?;
        let owner = task.execution().id.get();
        let members = 1 + usize::from(keep_first);
        self.db.execute_batch(&format!(
            "INSERT INTO operations VALUES(3,1,1,'select');
             INSERT INTO selections VALUES({owner},8,2,3,{members});
             INSERT INTO payloads VALUES({owner},x'000000000000000c',x'00000000000000000000000000000005');
             INSERT INTO payload_claims VALUES({owner},x'00000000000000000000000000000005');
             INSERT INTO selection_members VALUES({owner},2,x'000000000000000c');
             INSERT INTO selection_members SELECT {owner},2,x'000000000000000b' WHERE {members}=2;
             UPDATE selection_heads SET selection_version=2,pending_version=2 WHERE execution_id={owner};
             UPDATE tasks SET control_version=control_version+1,revision=revision+1,updated_seq=updated_seq+1;
             UPDATE event_cursor SET high_water=high_water+1;"
        ))?;
        Ok(())
    }

    fn confirm(&self) -> Result<()> {
        let task = self.task()?;
        let key = task.selection().expect("pending").key();
        let binding = task.writers().bindings().next().expect("writer");
        let group = scope::read(&self.db, binding, key)?;
        let choice = &group.choice;
        let flags = choice.priorities(choice.manifest()).expect("flags");
        let readback = choice
            .confirm(choice.manifest(), key.selection_version, &flags)
            .expect("priority readback");
        self.db.execute(
            "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
             VALUES(1,?1,?2,'select','applied',8,?3)",
            [task.execution().id.get(),binding.id.get(),key.selection_version.get()]
        )?;
        commit::selection_reply(&self.db, &task, binding, &readback)
    }
}

pub(super) fn sealed_writer() -> Result<(Connection, History, Checkpoint)> {
    let fixture = Fixture::running()?;
    let snapshot = fixture.seal(1)?;
    Ok((fixture.db, fixture.history, snapshot))
}
