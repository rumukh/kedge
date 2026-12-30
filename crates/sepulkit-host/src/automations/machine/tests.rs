//! A world with a clock, a disk and sessions, in which the host can die at any moment.

use std::collections::HashMap;

use jiff::{ToSpan as _, Zoned, tz::TimeZone};
use sepulkit_core::message::Part;
use sepulkit_link::{
    automations::{self as shared, DefinitionExtra},
    when::When,
};

use super::*;
use crate::automations::prompt;

const CREDIT: u64 = 1_000_000_000;

/// When the host dies while it does something.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Death {
    /// It has decided what to do, but hasn't saved that.
    BeforeSaving,
    /// It has saved what it wanted to do, and hasn't done anything of it.
    AfterSaving,
    /// It has done it, but hasn't heard what came of it.
    AfterDoing,
}

/// How agents behave here.
#[derive(Clone)]
struct Agent {
    takes: SignedDuration,
    /// What each of its replies costs. There's one in every minute, and one at the end.
    cost: u64,
    how: End,
    is_quiet: bool,
}

/// What a session has of a prompt.
struct Talk {
    automation: String,
    /// Whether the command that looks first didn't work.
    is_repair: bool,
    started: Timestamp,
    cost: u64,
    ended: Option<End>,
}

struct World {
    now: Timestamp,
    zone: TimeZone,
    /// What's saved.
    disk: Machine,
    host: Machine,
    dies: Option<Death>,
    /// Every prompt that a session has ever taken.
    talks: HashMap<PromptId, Talk>,
    agent: Agent,
    /// What commands print.
    prints: Result<String, String>,
    looks: u32,
    /// Sessions that were cleared up.
    tidied: Vec<Action>,
    starts: u32,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    all: Vec<Automation>,
    gone: VecDeque<String>,
}

impl World {
    fn new(now: &str) -> Self {
        let now: Zoned = now.parse().unwrap();
        Self {
            now: now.timestamp(),
            zone: now.time_zone().clone(),
            disk: Machine::default(),
            host: Machine::default(),
            dies: None,
            talks: HashMap::new(),
            agent: Agent {
                takes: SignedDuration::from_mins(3),
                cost: CREDIT,
                how: End::Completed,
                is_quiet: false,
            },
            prints: Ok(String::new()),
            looks: 0,
            tidied: Vec::new(),
            starts: 0,
        }
    }

    fn at(&self, text: &str) -> Timestamp {
        let date: jiff::civil::DateTime = text.parse().unwrap();
        date.to_zoned(self.zone.clone()).unwrap().timestamp()
    }

    fn new_one(&self, id: &str, when: &str, change: impl FnOnce(&mut DefinitionExtra)) -> New {
        let when = When::read(when, &self.now.to_zoned(self.zone.clone())).unwrap();
        let mut definition = shared::define(id, "Look at it");
        let mut extra = DefinitionExtra {
            zone: self.zone.iana_name().map(str::to_owned),
            ..DefinitionExtra::default()
        };
        change(&mut extra);
        extra.put_into(&mut definition);
        shared::set_when(&mut definition, &when, extra.once);
        New {
            id: id.into(),
            plan: Plan::read(&definition).unwrap(),
            definition,
            by: None,
            from: None,
            links: 0,
            needs_trust: false,
            printed: extra.look.is_some().then(|| self.prints.clone().unwrap()),
        }
    }

    fn add(&mut self, when: &str) {
        self.add_with("a", when, |_| {});
    }

    fn add_with(&mut self, id: &str, when: &str, change: impl FnOnce(&mut DefinitionExtra)) {
        let new = self.new_one(id, when, change);
        self.tell(Event::Add(Box::new(new))).unwrap();
    }

    /// Changes what one has, as a client would.
    fn change(&mut self, id: &str, change: impl FnOnce(&mut AutomationDefinition)) {
        let mut definition = self.host.find(id).unwrap().definition.clone();
        let look = DefinitionExtra::of(&definition).look;
        change(&mut definition);
        let is_new = DefinitionExtra::of(&definition).look != look;
        let new = New {
            id: id.into(),
            plan: Plan::read(&definition).unwrap(),
            definition,
            by: None,
            from: None,
            links: 0,
            needs_trust: false,
            printed: is_new.then(|| self.prints.clone().unwrap()),
        };
        self.tell(Event::Change(Box::new(new))).unwrap();
    }

    fn start(&mut self) {
        self.starts += 1;
        assert!(self.starts < 1_000, "it dies again and again");
        let (all, gone) = (self.disk.all.clone(), self.disk.gone.clone());
        let saved = serde_json::to_string(&Saved { all, gone }).unwrap();
        let saved: Saved = serde_json::from_str(&saved).unwrap();
        self.host = Machine::new(saved.all, saved.gone);
        self.tell(Event::Started).unwrap();
    }

    fn dies_now(&mut self, death: Death) -> bool {
        self.dies.take_if(|it| *it == death).is_some()
    }

    /// Like the host: it saves first, and then does what follows. If it dies, the next one starts at
    /// once.
    fn tell(&mut self, event: Event) -> Result<(), String> {
        let mut next = self.host.clone();
        let actions = next.step(self.now, event)?;
        if next != self.host || !actions.is_empty() {
            if self.dies_now(Death::BeforeSaving) {
                self.start();
                return Ok(());
            }
            self.disk = next.clone();
        }
        self.host = next;
        if !actions.is_empty() && self.dies_now(Death::AfterSaving) {
            self.start();
            return Ok(());
        }
        for action in actions {
            let is_real = !matches!(
                action,
                Action::GiveUp(..) | Action::TidyUp { .. } | Action::Forget { .. }
            );
            let heard = self.carry_out(action);
            if is_real && self.dies_now(Death::AfterDoing) {
                self.start();
                return Ok(());
            }
            for event in heard {
                self.tell(event)?;
            }
        }
        Ok(())
    }

    fn carry_out(&mut self, action: Action) -> Vec<Event> {
        let run_of = |id: &str, run: Uuid| self.host.find(id)?.run(run).cloned();
        match action {
            Action::Look(_, look) => {
                self.looks += 1;
                let printed = self.prints.clone();
                vec![Event::Looked { look, printed }]
            }
            Action::Start(id, run) => {
                let Some(run) = run_of(&id, run) else {
                    return Vec::new();
                };
                self.talks.entry(run.prompt).or_insert(Talk {
                    automation: id,
                    is_repair: matches!(run.printed, Some(Err(_))),
                    started: self.now,
                    cost: 0,
                    ended: None,
                });
                self.check();
                self.how_is(&run)
            }
            Action::Ask(id, run) => {
                let run = run_of(&id, run);
                run.map(|run| self.how_is(&run)).unwrap_or_default()
            }
            Action::Resume(id, run) => {
                let Some(run) = run_of(&id, run) else {
                    return Vec::new();
                };
                let talk = self.talks.get_mut(&run.prompt).unwrap();
                talk.ended = None;
                talk.started = self.now;
                Vec::new()
            }
            Action::Halt(id, run) => {
                let Some(run) = run_of(&id, run) else {
                    return Vec::new();
                };
                let talk = self.talks.get_mut(&run.prompt).unwrap();
                let why = Why::Limit;
                let message = "It has reached its limit.".into();
                talk.ended.get_or_insert(End::Failed { why, message });
                self.how_is(&run).pop().into_iter().collect()
            }
            action @ (Action::GiveUp(..) | Action::TidyUp { .. } | Action::Forget { .. }) => {
                self.tidied.push(action);
                Vec::new()
            }
        }
    }

    /// What the session of a run says about it.
    fn how_is(&self, run: &Run) -> Vec<Event> {
        let talk = &self.talks[&run.prompt];
        let mut news = vec![News::Given, News::Cost(talk.cost)];
        if let Some(how) = &talk.ended {
            news.push(News::Ended {
                how: how.clone(),
                said: "That's it.".into(),
                is_quiet: self.agent.is_quiet,
            });
        }
        let heard = news
            .into_iter()
            .map(|news| Event::Heard { run: run.id, news });
        heard.collect()
    }

    /// Agents work, and tell what it costs.
    fn work(&mut self) {
        let mut heard = Vec::new();
        for (prompt, talk) in &mut self.talks {
            if talk.ended.is_some() {
                continue;
            }
            // The clock may have been set back.
            let worked = self.now.duration_since(talk.started);
            let worked = worked.max(SignedDuration::ZERO);
            let is_done = worked >= self.agent.takes;
            let replies = worked.min(self.agent.takes).as_mins() as u64 + u64::from(is_done);
            let more = replies * self.agent.cost;
            if more <= talk.cost && !is_done {
                continue;
            }
            talk.cost = talk.cost.max(more);
            if is_done {
                talk.ended = Some(self.agent.how.clone());
            }
            heard.push((talk.automation.clone(), *prompt));
        }
        for (id, prompt) in heard {
            let runs = |it: &Automation| it.runs.iter().find(|run| run.prompt == prompt).cloned();
            if let Some(run) = self.host.find(&id).and_then(runs) {
                for event in self.how_is(&run) {
                    self.tell(event).unwrap();
                }
            }
        }
    }

    fn tick(&mut self) {
        self.tell(Event::Tick).unwrap();
    }

    /// Lets time go by. If somebody works, that's minute by minute.
    fn go_on_until(&mut self, end: Timestamp) {
        while self.now < end {
            let minute = Timestamp::from_second((self.now.as_second() / 60 + 1) * 60).unwrap();
            let mut talks = self.talks.values();
            let is_wrong = |it: &Automation| it.settled.duration_since(self.now) > FAR_BACK;
            let next =
                match talks.any(|it| it.ended.is_none()) || self.host.all.iter().any(is_wrong) {
                    true => minute,
                    false => self
                        .host
                        .next(self.now)
                        .map_or(end, |next| next.max(minute)),
                };
            self.now = next.min(end);
            self.work();
            self.tick();
        }
        // What's over is gone after a moment.
        self.tick();
    }

    fn go_on(&mut self, time: SignedDuration) {
        self.go_on_until(self.now + time);
    }

    /// The computer sleeps, or is off.
    fn sleep_until(&mut self, end: Timestamp) {
        self.now = end;
        self.work();
        self.tick();
    }

    /// Never two at once, whatever happens.
    fn check(&self) {
        for it in &self.host.all {
            let open = self.talks.values().filter(|talk| talk.automation == it.id);
            let open = open.filter(|talk| talk.ended.is_none()).count();
            assert!(open <= 1, "{} runs {open} times at once", it.id);
        }
    }

    /// When the runs of an automation were due, in local time. The oldest one comes first.
    fn times(&self, id: &str) -> Vec<String> {
        let it = self.host.find(id).unwrap();
        let times = it.runs.iter().rev().filter_map(|run| match &run.cause {
            Cause::Time { at, is_late, .. } => {
                let at = at.to_zoned(self.zone.clone()).strftime("%m-%d %H:%M");
                Some(format!("{at}{}", if *is_late { " late" } else { "" }))
            }
            Cause::Hand(_) => None,
        });
        times.collect()
    }

    fn one(&self) -> &Automation {
        self.host.find("a").unwrap()
    }
}

/// On the first night, there's no 2:30. On the second one, there are two.
#[test]
fn it_runs_once_in_the_nights_when_the_clock_changes() {
    for (start, expected) in [
        (
            "2027-03-26T12:00:00+01:00[Europe/Berlin]",
            ["03-27 02:30", "03-28 03:30", "03-29 02:30", "03-30 02:30"],
        ),
        (
            "2027-10-29T12:00:00+02:00[Europe/Berlin]",
            ["10-30 02:30", "10-31 02:30", "11-01 02:30", "11-02 02:30"],
        ),
    ] {
        let mut world = World::new(start);
        world.add("every day at 2:30");
        world.go_on(SignedDuration::from_hours(4 * 24));
        assert_eq!(world.times("a"), expected);
        assert_eq!(world.talks.len(), 4);
    }
}

#[test]
fn a_clock_that_jumps_a_year_ahead_and_back_makes_no_mess() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every day at 9:00");
    world.go_on(SignedDuration::from_hours(24));
    assert_eq!(world.times("a"), ["01-05 09:00"]);

    // A single run for the whole year.
    let before = world.now;
    world.sleep_until(world.at("2028-01-05T12:01"));
    world.go_on(SignedDuration::from_mins(20));
    assert_eq!(world.times("a"), ["01-05 09:00", "01-05 09:00 late"]);

    // And back again. After a moment, it goes by the right time.
    world.now = before + SignedDuration::from_mins(21);
    world.go_on(SignedDuration::from_hours(3 * 24));
    let days = ["01-06 09:00", "01-07 09:00", "01-08 09:00"];
    assert_eq!(world.times("a")[2..], days);
}

/// A small computer without a battery for its clock wakes up in 1970.
#[test]
fn nothing_runs_twice_if_the_clock_is_wrong_for_a_moment() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.go_on(SignedDuration::from_mins(130));
    assert_eq!(world.times("a").len(), 2);
    let now = world.now;
    world.now = Timestamp::UNIX_EPOCH;
    world.start();
    world.go_on(SignedDuration::from_mins(5));
    world.now = now + SignedDuration::from_mins(5);
    world.tick();
    assert_eq!(world.times("a").len(), 2);
    world.go_on(SignedDuration::from_mins(60));
    assert_eq!(world.times("a").len(), 3);
}

/// Some computers think that it's the time of another zone until somebody tells them.
#[test]
fn what_has_run_already_does_not_run_again_after_the_clock_was_set_back() {
    let mut world = World::new("2027-01-04T07:00:00+01:00[Europe/Berlin]");
    world.add("every day at 9:00");
    world.sleep_until(world.at("2027-01-04T10:00"));
    world.go_on(SignedDuration::from_mins(10));
    world.now = world.at("2027-01-04T08:10");
    world.go_on(SignedDuration::from_hours(24));
    assert_eq!(world.times("a"), ["01-04 09:00 late"]);
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!(world.times("a").len(), 2);
}

#[test]
fn a_computer_that_sleeps_through_ten_runs_makes_up_for_one() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.go_on(SignedDuration::from_mins(70));
    world.sleep_until(world.at("2027-01-04T23:20"));
    world.go_on(SignedDuration::from_mins(50));
    let expected = ["01-04 13:00", "01-04 23:00 late", "01-05 00:00"];
    assert_eq!(world.times("a"), expected);
    assert_eq!(world.talks.len(), 3);
}

#[test]
fn a_run_begins_once_whenever_the_host_dies() {
    for death in [Death::BeforeSaving, Death::AfterSaving, Death::AfterDoing] {
        for look in [None, Some("list-issues".to_owned())] {
            for once in [false, true] {
                let mut world = World::new("2027-01-04T08:00:00+01:00[Europe/Berlin]");
                world.prints = Ok(String::new());
                world.add_with("a", "every day at 9:00", |extra| {
                    extra.look = look.clone();
                    extra.once = once;
                });
                world.prints = Ok("something new".into());
                world.go_on_until(world.at("2027-01-04T08:59"));
                world.dies = Some(death);
                world.go_on(SignedDuration::from_mins(30));
                let about = format!("{death:?}, {look:?}, {once}");
                assert_eq!(world.dies, None, "{about}");
                assert_eq!(world.starts, 1, "{about}");
                assert_eq!(world.talks.len(), 1, "{about}");
                assert_eq!(world.host.find("a").is_none(), once, "{about}");
            }
        }
    }
}

/// The next version starts with what the last one has saved, and it takes a while until it's there.
#[test]
fn a_run_that_is_due_during_a_change_of_the_version_begins_in_the_next_one() {
    let mut world = World::new("2027-01-04T08:00:00+01:00[Europe/Berlin]");
    world.add("every day at 9:00");
    world.go_on_until(world.at("2027-01-04T08:59"));
    world.now = world.at("2027-01-04T09:01");
    world.start();
    world.go_on(SignedDuration::from_hours(3));
    assert_eq!(world.times("a"), ["01-04 09:00"]);
    assert_eq!(world.talks.len(), 1);
}

#[test]
fn what_is_due_while_it_still_runs_is_left_out() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(25);
    world.add("every 10 minutes");
    world.go_on(SignedDuration::from_mins(31));
    assert_eq!(world.times("a"), ["01-04 12:10"]);
    let left_out = world.one().left_out.clone().unwrap();
    assert_eq!((left_out.count, left_out.why), (2, LeaveReason::Running));
    assert_eq!(left_out.last, world.at("2027-01-04T12:30"));
    world.go_on(SignedDuration::from_mins(10));
    assert_eq!(world.times("a"), ["01-04 12:10", "01-04 12:40"]);
    assert_eq!(world.one().left_out, None);
}

#[test]
fn something_that_should_only_run_in_time_is_left_out_if_it_is_late() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.change("a", |definition| {
        let trigger = &mut definition.triggers[0];
        let ahp_types::state::AutomationTrigger::Schedule(trigger) = trigger else {
            unreachable!()
        };
        trigger.misfire_policy = Some(ahp_types::state::AutomationMisfirePolicy::Skip);
    });
    world.sleep_until(world.at("2027-01-04T15:30"));
    let left_out = world.one().left_out.clone().unwrap();
    assert_eq!((left_out.count, left_out.why), (3, LeaveReason::Late));
    world.go_on(SignedDuration::from_mins(40));
    assert_eq!(world.times("a"), ["01-04 16:00"]);
}

#[test]
fn a_single_time_comes_once_also_if_it_is_late() {
    for is_late in [false, true] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add("tomorrow at 18:00");
        if is_late {
            world.sleep_until(world.at("2027-01-07T08:00"));
        }
        world.go_on(SignedDuration::from_hours(48));
        assert_eq!(world.host.find("a"), None);
        assert_eq!(world.talks.len(), 1);
        // The client hasn't heard of that yet, and asks once more.
        let again = world.new_one("a", "tomorrow at 18:00", |_| {});
        assert!(world.tell(Event::Add(Box::new(again))).is_err());
        assert_eq!(world.talks.len(), 1);
    }
}

#[test]
fn a_single_time_waits_for_a_run_that_somebody_wanted() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    world.go_on(SignedDuration::from_mins(59));
    let wish = |world: &mut World| {
        let (id, wish) = ("a".into(), "1".into());
        world.tell(Event::Run { id, wish, by: None })
    };
    wish(&mut world).unwrap();
    // Asked once more, it's still the same run.
    wish(&mut world).unwrap();
    assert_eq!(world.talks.len(), 1);
    world.go_on(SignedDuration::from_mins(20));
    assert_eq!(world.talks.len(), 2);
    assert_eq!(world.host.find("a"), None);
}

#[test]
fn an_automation_that_only_fails_stops_and_says_so() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.go_on(SignedDuration::from_mins(30));
    let fails = |why| End::Failed {
        why,
        message: "It's broken.".into(),
    };
    // One that works in between starts the count anew.
    for how in [
        fails(Why::Other),
        fails(Why::Other),
        End::Completed,
        End::Cancelled,
        fails(Why::Other),
        fails(Why::Other),
    ] {
        world.agent.how = how;
        world.go_on(SignedDuration::from_hours(1));
        assert!(world.one().definition.enabled);
    }
    world.agent.how = fails(Why::Other);
    world.go_on(SignedDuration::from_hours(5));
    assert_eq!(world.talks.len(), 7);
    let problem = world.one().problem.clone().unwrap();
    assert!(problem.contains("3 times in a row"), "{problem}");
    assert!(problem.contains("It's broken."), "{problem}");

    // Somebody has repaired it. What was due in the meantime is over.
    world.agent.how = End::Completed;
    world.change("a", |definition| definition.enabled = true);
    assert_eq!(world.one().problem, None);
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!(world.talks.len(), 8);
}

#[test]
fn after_an_outage_the_same_run_goes_on() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.how = End::Failed {
        why: Why::Outage,
        message: "There's no connection.".into(),
    };
    world.add("tomorrow at 9:00");
    world.go_on_until(world.at("2027-01-05T12:00"));
    let run = world.one().active().unwrap();
    assert!(run.started.is_some());
    world.agent.how = End::Completed;
    // By now, it only tries once an hour.
    world.go_on(SignedDuration::from_mins(65));
    assert_eq!(world.host.find("a"), None);
    assert_eq!(world.talks.len(), 1);
    assert_eq!(world.tidied, [], "nobody had to hear of it");
}

#[test]
fn an_outage_does_not_last_for_ever() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.how = End::Failed {
        why: Why::Outage,
        message: "There's no connection.".into(),
    };
    world.add("every day at 13:00");
    world.go_on(SignedDuration::from_hours(5 * 24));
    // It isn't the automation's fault, so it goes on.
    assert!(world.one().definition.enabled);
    let over = world.one().runs.iter().filter(|run| run.ended.is_some());
    let over = over.count();
    assert!(over > 1, "{over}");
    // The user hears of each one that's over.
    let given_up = |it: &&Action| matches!(it, Action::GiveUp(..));
    assert_eq!(world.tidied.iter().filter(given_up).count(), over);
}

#[test]
fn it_only_starts_an_agent_if_its_command_has_something_new() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.prints = Ok("#1 Crash\n#2 Typo\n".into());
    world.add_with("a", "every 10 minutes", |extra| {
        extra.look = Some("list-issues".into());
    });
    // Those were there already.
    world.go_on(SignedDuration::from_mins(25));
    assert_eq!((world.looks, world.talks.len()), (2, 0));

    world.prints = Ok("#3 Slow\n#2 Typo\n\n".into());
    world.go_on(SignedDuration::from_mins(40));
    assert_eq!((world.looks, world.talks.len()), (6, 1));

    // If something was gone in between, it's new again.
    for (prints, runs) in [("#2 Typo", 1), ("", 1), ("#2 Typo", 2), ("#2 Typo", 2)] {
        world.prints = Ok(prints.into());
        world.go_on(SignedDuration::from_mins(10));
        assert_eq!(world.talks.len(), runs, "{prints}");
    }

    // Nobody has cared for that one.
    world.agent.how = End::Failed {
        why: Why::Other,
        message: "It's broken.".into(),
    };
    world.prints = Ok("#4 Loud".into());
    world.go_on(SignedDuration::from_mins(10));
    world.agent.how = End::Completed;
    world.go_on(SignedDuration::from_mins(10));
    assert_eq!(world.talks.len(), 4);
    assert_eq!(world.one().failures, 0);
    world.go_on(SignedDuration::from_mins(30));
    assert_eq!(world.talks.len(), 4);
}

/// The build may be through before anybody waits for it.
#[test]
fn whoever_waits_for_something_does_not_miss_it() {
    for (first, later) in [("", "it's through"), ("it's through", "it's through")] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.prints = Ok(first.into());
        world.add_with("a", "every 2 minutes", |extra| {
            extra.look = Some("is-it-through".into());
            extra.once = true;
        });
        assert_eq!(world.talks.len(), usize::from(!first.is_empty()));
        world.go_on(SignedDuration::from_mins(20));
        world.prints = Ok(later.into());
        world.go_on(SignedDuration::from_mins(20));
        assert_eq!(world.talks.len(), 1);
        assert_eq!(world.host.find("a"), None);
    }
}

/// The agent that waited may have told the user that they'll hear of it.
#[test]
fn whoever_waits_in_vain_hears_of_it_after_a_week() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    for (id, once) in [("a", true), ("b", false)] {
        world.add_with(id, "every 2 hours", |extra| {
            extra.look = Some("is-it-through".into());
            extra.once = once;
        });
    }
    world.go_on_until(world.at("2027-01-11T11:59:00"));
    assert_eq!(world.talks.len(), 0);
    world.go_on(SignedDuration::from_mins(2));
    let it = world.host.find("a").unwrap();
    let prompt = prompt::of(it, &it.runs[0]).unwrap().message;
    let Some(Part::Text(why)) = prompt.parts.last() else {
        panic!("{prompt:?}");
    };
    let expected = "Since Monday, 4 January 2027 at 12:00 (Europe/Berlin), this command has looked";
    assert!(why.starts_with(expected), "{why}");
    world.go_on(SignedDuration::from_hours(24));
    assert_eq!(world.talks.len(), 1);
    assert_eq!(world.host.find("a"), None);
    assert!(world.host.find("b").unwrap().runs.is_empty());
}

/// The network may be gone for a few minutes. An agent finds out why, but what it waits for is still
/// to come.
#[test]
fn a_command_that_fails_does_not_end_the_waiting() {
    let look = |command: &str| {
        let look = Some(command.to_owned());
        move |extra: &mut DefinitionExtra| (extra.look, extra.once) = (look, true)
    };
    for repairs in [false, true] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "every 2 minutes", look("is-it-through"));
        world.prints = Err("There's no connection.".into());
        world.go_on(SignedDuration::from_mins(9));
        assert_eq!(world.talks.len(), 1);
        world.prints = Ok(String::new());
        if repairs {
            world.change("a", |definition| {
                let mut extra = DefinitionExtra::of(definition);
                look("is-it-through --really")(&mut extra);
                extra.put_into(definition);
            });
        }
        world.go_on(SignedDuration::from_mins(30));
        assert_eq!(world.talks.len(), 1);
        assert!(world.one().definition.enabled);
        world.prints = Ok("It's through.".into());
        world.go_on(SignedDuration::from_mins(30));
        assert_eq!(world.talks.len(), 2);
        assert_eq!(world.host.find("a"), None);
    }
    // If it never works again, it stays there and says why.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every 2 minutes", look("is-it-through"));
    world.prints = Err("There's no such command.".into());
    world.go_on(SignedDuration::from_hours(24));
    assert_eq!(world.talks.len(), 3);
    let problem = world.one().problem.clone().unwrap();
    assert!(problem.contains("Its command doesn't work."), "{problem}");
}

/// "Somebody still objects, so I'll look again tomorrow." Clients send what they know, and that's an
/// automation whose only run has switched it off.
#[test]
fn in_its_only_run_it_can_get_another_one() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    world.go_on(SignedDuration::from_mins(61));
    assert!(world.one().active().is_some());
    let tomorrow = When::read("tomorrow at 13:00", &world.now.to_zoned(world.zone.clone()));
    let tomorrow = tomorrow.unwrap();
    world.change("a", |definition| {
        assert!(!definition.enabled);
        shared::set_when(definition, &tomorrow, false);
    });
    world.go_on(SignedDuration::from_hours(23));
    assert_eq!(world.talks.len(), 1);
    world.go_on(SignedDuration::from_hours(2));
    assert_eq!(world.talks.len(), 2);
    assert_eq!(world.host.find("a"), None);

    // It has waited for a week in vain, and that's worth another one.
    world.add_with("b", "every 2 hours", |extra| {
        extra.look = Some("is-it-through".into());
        extra.once = true;
    });
    world.go_on_until(world.at("2027-01-12T16:01"));
    assert!(world.host.find("b").unwrap().active().is_some());
    world.change("b", |definition| definition.enabled = true);
    world.go_on_until(world.at("2027-01-19T15:59"));
    assert_eq!(world.talks.len(), 3);
    world.go_on(SignedDuration::from_hours(4));
    assert_eq!(world.talks.len(), 4);
    assert_eq!(world.host.find("b"), None);
}

#[test]
fn a_run_says_who_has_set_it_up() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let agent = "ahp-session:/one";
    for (id, from, session, expected) in [
        ("a", None, None, "The user has set this up."),
        (
            "b",
            Some(agent),
            Some(agent),
            "You have set this up yourself.",
        ),
        (
            "c",
            Some(agent),
            None,
            "An agent has set this up for the user, in this session: `sepulkit show one`.",
        ),
    ] {
        let mut new = world.new_one(id, "in 5 minutes", |extra| {
            extra.session = session.map(str::to_owned);
        });
        new.from = from.map(str::to_owned);
        world.tell(Event::Add(Box::new(new))).unwrap();
        world.go_on(SignedDuration::from_mins(5));
        let it = world.host.find(id).unwrap();
        let prompt = prompt::of(it, &it.runs[0]).unwrap().message;
        let Some(Part::Text(about)) = prompt.parts.get(1) else {
            panic!("{prompt:?}");
        };
        assert!(about.contains(expected), "{about}");
    }
}

#[test]
fn an_agent_finds_out_why_a_command_does_not_work() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", |extra| {
        extra.look = Some("list-issues".into());
    });
    // A short trouble isn't worth anything.
    world.prints = Err("There's no such command.".into());
    world.go_on(SignedDuration::from_mins(61));
    assert_eq!((world.looks, world.talks.len()), (2, 0));
    world.prints = Ok(String::new());
    world.go_on(SignedDuration::from_mins(30));
    assert_eq!((world.looks, world.talks.len()), (3, 0));

    world.prints = Err("There's no such command.".into());
    world.go_on(SignedDuration::from_mins(40));
    assert_eq!((world.looks, world.talks.len()), (6, 1));
    assert_eq!(world.one().failures, 1);
    // It never works again, so it's over at some point.
    world.go_on(SignedDuration::from_hours(5));
    assert_eq!(world.talks.len(), 3);
    let problem = world.one().problem.clone().unwrap();
    assert!(problem.contains("Its command doesn't work."), "{problem}");
    // An agent gives it another command.
    world.prints = Ok("#1".into());
    world.change("a", |definition| {
        definition.enabled = true;
        let extra = DefinitionExtra {
            look: Some("list-issues --open".into()),
            ..DefinitionExtra::of(definition)
        };
        extra.put_into(definition);
    });
    assert_eq!(world.one().known, ["#1"]);
    world.go_on(SignedDuration::from_hours(2));
    assert_eq!(world.talks.len(), 3);
}

#[test]
fn it_never_costs_more_than_it_may() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(8);
    world.add_with("a", "every 10 minutes", |extra| extra.limit = Some(12));
    // Nine replies in the first run, and three in the second one.
    world.go_on(SignedDuration::from_hours(3));
    assert_eq!(world.talks.len(), 2);
    assert_eq!(world.one().cost_of_day(world.now), 12 * CREDIT);
    let left_out = world.one().left_out.clone().unwrap();
    assert_eq!(left_out.why, LeaveReason::Limit);
    assert!(world.one().definition.enabled);
    assert_eq!(world.one().failures, 0);
    let wish = "1".into();
    let by_hand = Event::Run {
        id: "a".into(),
        wish,
        by: None,
    };
    let problem = world.tell(by_hand).unwrap_err();
    assert!(problem.contains("its limit of 12 credits"), "{problem}");

    // Whoever raises it wants the same run to go on.
    let set_limit = |limit: Option<u32>| {
        move |definition: &mut AutomationDefinition| {
            let extra = DefinitionExtra {
                limit,
                ..DefinitionExtra::of(definition)
            };
            extra.put_into(definition);
        }
    };
    world.change("a", set_limit(Some(11)));
    assert_eq!(world.one().active(), None);
    world.change("a", set_limit(Some(20)));
    assert!(world.one().active().is_some());
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!(world.one().cost_of_day(world.now), 20 * CREDIT);

    // The next day is a new one.
    world.go_on_until(world.at("2027-01-05T00:09"));
    let runs = world.talks.len();
    world.go_on(SignedDuration::from_hours(2));
    assert_eq!(world.one().cost_of_day(world.now), 20 * CREDIT);
    assert!(world.talks.len() > runs);

    world.change("a", set_limit(None));
    world.go_on(SignedDuration::from_hours(5));
    assert!(world.one().cost_of_day(world.now) > 100 * CREDIT);
}

/// It has only this one run, so it shouldn't be lost.
#[test]
fn a_single_run_at_its_limit_can_go_on() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(8);
    world.add_with("a", "today at 13:00", |extra| extra.limit = Some(2));
    world.go_on(SignedDuration::from_hours(3));
    let problem = world.one().problem.clone().unwrap();
    assert!(problem.contains("limit"), "{problem}");
    world.change("a", |definition| {
        let extra = DefinitionExtra {
            limit: None,
            ..DefinitionExtra::of(definition)
        };
        extra.put_into(definition);
    });
    world.go_on(SignedDuration::from_mins(20));
    assert_eq!(world.host.find("a"), None);
    assert_eq!(world.talks.len(), 1);
}

fn set_limit(limit: Option<u32>) -> impl Fn(&mut AutomationDefinition) {
    move |definition| {
        let extra = DefinitionExtra {
            limit,
            ..DefinitionExtra::of(definition)
        };
        extra.put_into(definition);
    }
}

/// Its cost counts for another day by then, so it's below its limit again.
#[test]
fn only_a_higher_limit_continues_the_run_of_yesterday() {
    for change in [
        |definition: &mut AutomationDefinition| definition.enabled = false,
        |definition: &mut AutomationDefinition| definition.title = "Another name".into(),
        |definition: &mut AutomationDefinition| set_limit(Some(1))(definition),
        |definition: &mut AutomationDefinition| set_limit(Some(3))(definition),
    ] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.agent.takes = SignedDuration::from_mins(8);
        world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(2));
        world.go_on(SignedDuration::from_hours(20));
        assert_eq!(world.one().active(), None);
        world.change("a", change);
        let limit = world.one().plan.as_ref().unwrap().limit;
        let is_higher = limit == Some(3 * CREDIT);
        assert_eq!(world.one().active().is_some(), is_higher);
    }
}

#[test]
fn a_single_one_never_starts_twice_because_of_its_limit() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(30);
    world.prints = Ok("It's through.".into());
    world.add_with("a", "every 2 minutes", |extra| {
        extra.look = Some("is-it-through".into());
        (extra.once, extra.limit) = (true, Some(5));
    });
    world.go_on(SignedDuration::from_hours(1));
    assert!(world.one().problem.is_some());
    // Clients also switch it on, because it has stopped.
    world.change("a", |definition| {
        set_limit(Some(10))(definition);
        definition.enabled = true;
    });
    world.go_on(SignedDuration::from_hours(48));
    assert_eq!(
        world.one().cost_of_day(world.at("2027-01-04T13:00")),
        10 * CREDIT
    );
    assert_eq!(world.talks.len(), 1);
    // On another day, "go on" is enough.
    world.change("a", |definition| definition.enabled = true);
    world.go_on(SignedDuration::from_hours(48));
    assert_eq!(
        world.one().cost_of_day(world.at("2027-01-06T13:00")),
        10 * CREDIT
    );
    world.change("a", set_limit(None));
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!(world.talks.len(), 1);
    assert_eq!(world.host.find("a"), None);
}

/// Another agent would work on the same thing again.
#[test]
fn what_was_new_before_the_limit_is_known_after_it() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(8);
    world.add_with("a", "every 10 minutes", |extra| {
        extra.look = Some("list-issues".into());
        extra.limit = Some(2);
    });
    world.prints = Ok("#5".into());
    world.go_on(SignedDuration::from_mins(30));
    assert_eq!((world.talks.len(), world.one().active()), (1, None));
    world.change("a", set_limit(Some(50)));
    world.go_on(SignedDuration::from_hours(2));
    assert_eq!(world.talks.len(), 1);
    assert_eq!(world.one().known, ["#5"]);
}

#[test]
fn a_new_command_is_not_mistaken_for_the_old_one() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(8);
    world.add_with("a", "every 10 minutes", |extra| {
        extra.look = Some("list-issues".into());
    });
    world.prints = Ok("#5".into());
    world.go_on(SignedDuration::from_mins(12));
    assert!(world.one().active().is_some());
    world.prints = Ok("Issue 5".into());
    world.change("a", |definition| {
        let extra = DefinitionExtra {
            look: Some("list-issues --long".into()),
            ..DefinitionExtra::of(definition)
        };
        extra.put_into(definition);
    });
    world.go_on(SignedDuration::from_hours(2));
    assert_eq!(world.talks.len(), 1);
}

/// An agent may remove its own automations without a question. That mustn't be a way around the limit.
#[test]
fn whoever_removes_it_does_not_get_rid_of_the_limit() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(30);
    world.add_with("a", "every hour", |extra| extra.limit = Some(5));
    world.go_on(SignedDuration::from_mins(62));
    world.tell(Event::Remove("a".into())).unwrap();
    let wish = Event::Run {
        id: "a".into(),
        wish: "1".into(),
        by: None,
    };
    assert!(world.tell(wish).is_err(), "nobody finds it any more");
    // The next host knows of it, too.
    world.start();
    world.go_on(SignedDuration::from_hours(3));
    let talks: Vec<_> = world.talks.values().collect();
    let [talk] = talks[..] else {
        panic!("it has started again");
    };
    assert!(talk.cost < 7 * CREDIT, "{}", talk.cost);
    assert_eq!(world.host.find("a"), None);
    let again = world.new_one("a", "every hour", |_| {});
    assert!(world.tell(Event::Add(Box::new(again))).is_err());

    // What hasn't begun yet is gone at once.
    world.add_with("b", "every hour", |_| {});
    world.tell(Event::Remove("b".into())).unwrap();
    assert_eq!(world.host.find("b"), None);
}

/// It's saved, and then the host dies before it can tell the session.
#[test]
fn a_crash_loses_neither_a_higher_limit_nor_that_it_was_given_up() {
    for death in [Death::AfterSaving, Death::AfterDoing] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.agent.takes = SignedDuration::from_mins(8);
        world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(2));
        world.go_on(SignedDuration::from_hours(3));
        world.dies = Some(death);
        world.change("a", set_limit(Some(50)));
        assert_eq!((world.dies, world.starts), (None, 1));
        world.go_on(SignedDuration::from_hours(1));
        assert_eq!(world.one().cost_of_day(world.now), 9 * CREDIT, "{death:?}");
    }
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.how = End::Failed {
        why: Why::Outage,
        message: "There's no connection.".into(),
    };
    world.add("today at 13:00");
    world.go_on(SignedDuration::from_mins(90));
    let run = world.one().active().unwrap().id;
    let news = News::Ended {
        how: world.agent.how.clone(),
        said: String::new(),
        is_quiet: false,
    };
    let (now, ended) = (world.now + PATIENCE, Event::Heard { run, news });
    let expected = [Action::GiveUp("a".into(), run)];
    assert_eq!(world.host.step(now, ended).unwrap(), expected);
    let mut next = Machine::new(world.host.all.clone(), world.host.gone.clone());
    assert_eq!(next.step(now, Event::Started).unwrap(), expected);
}

#[test]
fn a_run_that_cannot_begin_is_a_failure() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    for (index, news) in [
        News::Busy,
        News::Refused("There's no such folder.".into()),
        News::Gone("Its session was deleted.".into()),
    ]
    .into_iter()
    .enumerate()
    {
        world.now += 1.hours();
        let mut actions = world.host.step(world.now, Event::Tick).unwrap();
        let Some(Action::Start(_, run)) = actions.pop() else {
            panic!("{actions:?}");
        };
        let heard = |world: &mut World, news| {
            let heard = Event::Heard { run, news };
            world.host.step(world.now, heard).unwrap()
        };
        heard(&mut world, news);
        let (it, now) = (world.one().clone(), world.now);
        match index {
            // It waits for the session, and then tries again.
            0 => {
                assert!(it.active().is_some());
                world.now = now + SHORTEST_PAUSE;
                let again = world.host.step(world.now, Event::Tick).unwrap();
                assert_eq!(again, [Action::Start("a".into(), run)]);
                let end = News::Ended {
                    how: End::Completed,
                    said: String::new(),
                    is_quiet: false,
                };
                heard(&mut world, News::Given);
                heard(&mut world, end);
                world.now = now;
            }
            // If the user has deleted the session of one run, the next one gets another.
            index => assert_eq!((it.failures, it.definition.enabled), (index as u32, true)),
        }
    }
    // Here, there's no point in trying that again.
    world.add_with("b", "in 5 minutes", |extra| {
        extra.session = Some("ahp-session:/one".into());
    });
    world.now += 5.minutes();
    world.host.step(world.now, Event::Tick).unwrap();
    let run = world.host.find("b").unwrap().runs[0].id;
    let news = News::Gone("Its session was deleted.".into());
    let gone = Event::Heard { run, news };
    world.host.step(world.now, gone).unwrap();
    let it = world.host.find("b").unwrap();
    assert_eq!(it.problem.as_deref(), Some("Its session was deleted."));
    assert!(!it.definition.enabled);
}

#[test]
fn only_what_nobody_needs_is_cleared_up() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.agent.is_quiet = true;
    world.go_on(SignedDuration::from_mins(150));
    let first = world.one().runs[1].session.clone();
    let tidy_up = |session: &str| {
        let session = session.to_owned();
        Action::TidyUp { session }
    };
    assert_eq!(world.tidied, [tidy_up(&first)]);

    // What had something to say stays, and so does what's still in the list.
    world.agent.is_quiet = false;
    world.go_on(SignedDuration::from_hours(1));
    world.tidied.clear();
    world.go_on(SignedDuration::from_hours(MOST_RUNS as i64));
    let is_forgotten = |it: &&Action| matches!(it, Action::Forget { .. });
    let forgotten: Vec<_> = world.tidied.iter().filter(is_forgotten).collect();
    assert_eq!(forgotten.len(), 2);
    assert_eq!(world.one().runs.len(), MOST_RUNS);
}

/// With nothing to report, an agent may still want to look again later.
#[test]
fn a_session_stays_while_something_goes_on_there() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.is_quiet = true;
    world.add("every hour");
    world.go_on(SignedDuration::from_mins(150));
    let runs = world.one().runs.iter().map(|run| run.session.clone());
    let [second, first] = &runs.collect::<Vec<_>>()[..] else {
        panic!("it should have run twice");
    };
    world.add_with("b", "in 10 days", |extra| {
        extra.session = Some(format!("ahp-session:/{first}"));
    });
    world.go_on(SignedDuration::from_hours(MOST_RUNS as i64));
    let forgotten = world.tidied.iter();
    let forgotten = forgotten.filter(|it| matches!(it, Action::Forget { .. }));
    let session = second.clone();
    assert_eq!(forgotten.collect::<Vec<_>>(), [&Action::Forget { session }]);
}

#[test]
fn what_a_lost_device_has_set_up_stops() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let (lost, other) = (GrantId::new(), GrantId::new());
    for (id, by) in [("a", Some(lost)), ("b", Some(other)), ("c", None)] {
        let mut new = world.new_one(id, "every hour", |_| {});
        new.by = by;
        world.tell(Event::Add(Box::new(new))).unwrap();
    }
    world.tell(Event::TakeBack(lost)).unwrap();
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!(world.talks.len(), 2);
    assert!(world.one().problem.is_some());
    // Somebody else can take it over.
    world.change("a", |definition| definition.enabled = true);
    assert_eq!(world.one().by, None);
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!(world.talks.len(), 5);
}

#[test]
fn the_page_can_show_what_others_have_defined() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.change("a", |definition| {
        let conditions = serde_json::json!([
            { "kind": "afterRuns", "max": 2 },
            { "kind": "afterDate", "date": "2027-01-04T20:30:00Z" },
        ]);
        definition.disable_conditions = serde_json::from_value(conditions).unwrap();
    });
    world.go_on(SignedDuration::from_hours(4));
    assert_eq!((world.one().admitted, world.talks.len()), (2, 2));
    assert!(!world.one().definition.enabled);
    // Switched on again, it may run as often once more, but not after that date.
    world.go_on_until(world.at("2027-01-04T20:10"));
    world.change("a", |definition| definition.enabled = true);
    world.go_on(SignedDuration::from_hours(4));
    assert_eq!((world.one().admitted, world.talks.len()), (1, 3));
    assert!(!world.one().definition.enabled);
}

/// A small generator, so that a failure can be repeated.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// It's a promise to the user, whatever happens in between and whoever changes it: it has run, or it's
/// still there, and if it doesn't go on, it says why.
#[test]
fn a_single_one_never_ends_in_silence() {
    for seed in 1..=60_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut world = World::new("2027-03-26T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "every 10 minutes", |extra| {
            extra.look = Some("is-it-through".into());
            (extra.once, extra.limit) = (true, Some(20));
        });
        world.add_with("b", "in 3 hours", |extra| extra.limit = Some(20));
        let mut changes = 0;
        for _ in 0..60 {
            let what = dice.roll(4);
            world.prints = match what {
                0 => Err("There's no connection.".into()),
                1 if dice.roll(6) == 0 => Ok("It's through.".into()),
                _ => Ok(String::new()),
            };
            if dice.roll(4) == 0 {
                world.dies = Some(match dice.roll(2) {
                    0 => Death::AfterSaving,
                    _ => Death::AfterDoing,
                });
            }
            world.agent.takes = SignedDuration::from_mins(dice.roll(40) as i64);
            world.agent.how = match dice.roll(4) {
                0 => End::Failed {
                    why: Why::Outage,
                    message: "There's no connection.".into(),
                },
                _ => End::Completed,
            };
            let id = ["a", "b"][dice.roll(2) as usize];
            let is_there = world.host.find(id).is_some_and(|it| !it.is_over);
            let now = world.now.to_zoned(world.zone.clone());
            match dice.roll(9) {
                0 if is_there => {
                    let limit = Some(5 + dice.roll(40) as u32);
                    world.change(id, set_limit(limit));
                }
                1 if is_there => world.change(id, |definition| definition.enabled = true),
                2 if is_there => {
                    let when = match id {
                        "a" => "every 20 minutes, until it has run once",
                        _ => "in 4 hours",
                    };
                    let when = When::read(when, &now).unwrap();
                    world.change(id, |it| shared::set_when(it, &when, false));
                }
                3 if is_there && id == "a" && world.prints.is_ok() => {
                    changes += 1;
                    world.change(id, |definition| {
                        let extra = DefinitionExtra {
                            look: Some(format!("is-it-through {changes}")),
                            ..DefinitionExtra::of(definition)
                        };
                        extra.put_into(definition);
                    });
                }
                4 => world.start(),
                5 => {
                    let asleep = SignedDuration::from_mins(dice.roll(900) as i64);
                    world.sleep_until(world.now + asleep);
                }
                _ => world.go_on(SignedDuration::from_mins(dice.roll(60) as i64)),
            }
            for id in ["a", "b"] {
                let about = format!("seed {seed}, {id}, {}", world.now);
                let talks = world.talks.values().filter(|talk| talk.automation == id);
                let has_run = talks.filter(|talk| !talk.is_repair).count() > 0;
                match world.host.find(id) {
                    None => assert!(has_run, "{about}: it's gone, and it has never run"),
                    Some(it) => {
                        let goes_on = it.definition.enabled || it.active().is_some() || it.is_over;
                        assert!(goes_on || it.problem.is_some(), "{about}: {it:?}");
                    }
                }
            }
        }
    }
}

/// Everything at once, in any order.
#[test]
fn whatever_happens_no_run_is_lost_and_none_comes_twice() {
    for seed in 1..=25_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut world = World::new("2027-03-26T12:00:00+01:00[Europe/Berlin]");
        let rhythms = ["every 10 minutes", "every hour", "every day at 2:30"];
        let limit = 40;
        for (id, when) in ["a", "b", "c"].into_iter().zip(rhythms) {
            let looks = dice.roll(2) == 0;
            world.add_with(id, when, |extra| {
                extra.limit = Some(limit);
                extra.look = looks.then(|| "list".into());
            });
        }
        let mut lines = 0;
        for _ in 0..40 {
            if dice.roll(3) == 0 {
                lines += 1;
                world.prints = Ok(format!("#{lines}"));
            }
            if dice.roll(3) == 0 {
                world.dies = Some(match dice.roll(3) {
                    0 => Death::BeforeSaving,
                    1 => Death::AfterSaving,
                    _ => Death::AfterDoing,
                });
            }
            world.agent.takes = SignedDuration::from_mins(dice.roll(30) as i64);
            let id = ["a", "b", "c"][dice.roll(3) as usize];
            match dice.roll(11) {
                0 => {
                    let asleep = SignedDuration::from_mins(dice.roll(3000) as i64);
                    world.sleep_until(world.now + asleep);
                }
                1 => {
                    // If it's more than a day, things may well come again.
                    let settled = world.host.all.iter().map(|it| it.settled).max();
                    let back = world.now - SignedDuration::from_mins(dice.roll(600) as i64);
                    world.now = back.max(settled.unwrap() - SignedDuration::from_hours(20));
                }
                2 => world.start(),
                3 => world.change(id, set_limit(Some(5 + dice.roll(limit.into()) as u32 % 36))),
                4 => world.change(id, |definition| definition.title.push('!')),
                5 => world.change(id, |definition| {
                    let look = DefinitionExtra::of(definition).look;
                    let extra = DefinitionExtra {
                        look: look.map(|look| look + " --more"),
                        ..DefinitionExtra::of(definition)
                    };
                    extra.put_into(definition);
                }),
                _ => world.go_on(SignedDuration::from_mins(dice.roll(200) as i64)),
            }
            for it in &world.host.all {
                let about = format!("seed {seed}, {}, {}", it.id, world.now);
                let mut times: Vec<Timestamp> = it
                    .runs
                    .iter()
                    .filter_map(|run| match run.cause {
                        Cause::Time { at, .. } => Some(at),
                        Cause::Hand(_) => None,
                    })
                    .collect();
                let count = times.len();
                times.sort();
                times.dedup();
                assert_eq!(times.len(), count, "{about}: the same time twice");
                let most = u64::from(limit) * CREDIT;
                for (day, cost) in &it.costs {
                    // Its last reply may be a bit too much.
                    let over = cost.saturating_sub(most);
                    assert!(over <= 32 * CREDIT, "{about}: {day} has cost {cost}");
                }
            }
        }
        // In peace, everything goes on.
        world.dies = None;
        world.agent.takes = SignedDuration::from_mins(2);
        world.agent.cost = 0;
        let latest = world.host.all.iter().map(|it| it.settled).max().unwrap();
        world.go_on_until(latest.max(world.now) + SignedDuration::from_hours(30));
        while world.host.all.iter().any(|it| it.active().is_some()) {
            world.go_on(SignedDuration::from_mins(1));
        }
        for it in &world.host.all {
            let (plan, about) = (it.plan.as_ref().unwrap(), format!("seed {seed}, {}", it.id));
            assert_eq!(plan.last(it.settled, world.now), None, "{about}");
            assert_eq!((&it.look, it.definition.enabled), (&None, true), "{about}");
        }
        let given: usize = world.host.all.iter().map(|it| it.admitted as usize).sum();
        assert_eq!(given, world.talks.len(), "seed {seed}");
    }
}
