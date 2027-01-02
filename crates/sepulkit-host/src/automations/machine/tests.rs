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

fn at_limit() -> End {
    End::Failed {
        why: Why::Limit,
        message: "It has reached its limit.".into(),
    }
}

fn failure(why: Why) -> End {
    End::Failed {
        why,
        message: "It's broken.".into(),
    }
}

fn in_session(extra: &mut DefinitionExtra) {
    extra.session = Some("ahp-session:/one".into());
}

fn failed(why: Why) -> News {
    ended(failure(why))
}

fn ended(how: End) -> News {
    News::Ended {
        how,
        said: String::new(),
        is_quiet: false,
    }
}

/// What the only turn of a run has cost.
fn costs(cost: u64) -> News {
    turn_costs(PromptId(Uuid::from_u128(1)), cost)
}

fn turn_costs(turn: PromptId, cost: u64) -> News {
    News::Cost {
        turn,
        cost: Price::credits(cost),
        is_late: false,
    }
}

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
    /// They leave something in the background that does nothing, and ends after this time.
    leaves: Option<SignedDuration>,
    /// They give some work to another agent, and that takes this one so long.
    gives: Option<SignedDuration>,
}

impl Agent {
    fn helper(&self, now: Timestamp) -> Option<Helper> {
        self.gives.map(|takes| Helper {
            session: SessionId::new(),
            turn: PromptId::new(),
            started: now,
            takes,
            cost: 0,
            before: 0,
            ended: None,
        })
    }
}

/// An agent that does something for a run in another session. It costs as much as all others.
struct Helper {
    session: SessionId,
    turn: PromptId,
    started: Timestamp,
    takes: SignedDuration,
    cost: u64,
    /// What it had cost when it went on after the limit.
    before: u64,
    ended: Option<End>,
}

impl Helper {
    fn work(&mut self, now: Timestamp, cost: u64) {
        let worked = now.duration_since(self.started);
        let worked = worked.clamp(SignedDuration::ZERO, self.takes);
        let is_done = worked == self.takes;
        let replies = worked.as_mins() as u64 + u64::from(is_done);
        self.cost = self.cost.max(self.before + replies * cost);
        self.ended = is_done.then_some(End::Completed);
    }

    fn news(&self) -> Vec<News> {
        let (turn, cost) = (self.turn, self.cost);
        let is_at_work = self.ended.is_none();
        vec![turn_costs(turn, cost), News::Leaves(is_at_work)]
    }
}

/// What a session has of a prompt.
struct Talk {
    automation: String,
    /// Whether the command that looks first didn't work.
    is_repair: bool,
    /// The name of the session, if it's one of the user.
    session: Option<String>,
    home: SessionId,
    /// Whether the prompt waits behind a turn of the user.
    is_queued: bool,
    started: Timestamp,
    /// What each of its turns has cost.
    turns: Vec<(PromptId, u64)>,
    /// What the last one had cost when it went on after a failure.
    before: u64,
    ended: Option<End>,
    /// When what it has left in the background ends.
    wakes: Option<Timestamp>,
    /// Nobody waited for that any more, so there may be another run by now.
    is_woken: bool,
    is_halted: bool,
    /// The user has written something else there after it had failed.
    is_taken_over: bool,
    helper: Option<Helper>,
}

impl Talk {
    fn cost(&self) -> u64 {
        self.turns.iter().map(|(_, cost)| cost).sum()
    }

    /// The session where another agent is at work for it.
    fn helps(&self) -> Option<SessionId> {
        let helper = self.helper.as_ref();
        let helper = helper.filter(|it| it.ended.is_none());
        helper.map(|it| it.session)
    }

    fn last_cost(&mut self) -> &mut u64 {
        &mut self.turns.last_mut().unwrap().1
    }
}

struct World {
    now: Timestamp,
    zone: TimeZone,
    /// What's saved.
    disk: Machine,
    host: Machine,
    dies: Option<Death>,
    /// What sessions and commands have said, and the host hasn't heard yet.
    said: VecDeque<Event>,
    /// They take their time, so something else happens before the host hears them.
    is_deaf: bool,
    /// Every prompt that a session has ever taken.
    talks: HashMap<PromptId, Talk>,
    /// The same prompt has begun in another session after these, because they've only said why it can't.
    left: Vec<Talk>,
    agent: Agent,
    /// What commands print.
    prints: Result<String, String>,
    looks: u32,
    /// Sessions that were cleared up.
    tidied: Vec<Action>,
    starts: u32,
    /// Why no run can begin, for example because the folder is gone.
    refuses: Option<String>,
    /// Why no command may look.
    never_looks: Option<String>,
    /// Whether the user has a long turn in their own session.
    is_busy: bool,
    /// The last question to all runs is long ago, for example because the computer has slept. So the next one comes
    /// with each look at the clock.
    asks_at_once: bool,
    /// Their own session isn't there any more.
    is_deleted: bool,
    /// They have archived it.
    is_archived: bool,
    /// Nobody has this right any more.
    lost: Option<GrantId>,
    /// The user has let these go on after a failure. So they can be at work next to a new one.
    taken_up: HashSet<PromptId>,
    /// The host has just started. Each session that was at work says that it still is, before any time goes by.
    is_new_host: bool,
    /// How often the clock was in 1970. That's another day, with a limit of its own.
    other_days: u64,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    all: Vec<Automation>,
    #[serde(flatten)]
    gone: Gone,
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
            said: VecDeque::new(),
            is_deaf: false,
            talks: HashMap::new(),
            left: Vec::new(),
            agent: Agent {
                takes: SignedDuration::from_mins(3),
                cost: CREDIT,
                how: End::Completed,
                is_quiet: false,
                leaves: None,
                gives: None,
            },
            prints: Ok(String::new()),
            looks: 0,
            tidied: Vec::new(),
            starts: 0,
            refuses: None,
            never_looks: None,
            is_busy: false,
            asks_at_once: false,
            is_deleted: false,
            is_archived: false,
            lost: None,
            taken_up: HashSet::new(),
            is_new_host: false,
            other_days: 0,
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
            from_runs_of: None,
            allow_all: None,
            work: None,
            chain: None,
            sent_from: None,
            source: None,
            needs_trust: false,
            printed: extra.look.is_some().then(|| self.prints.clone().unwrap()),
            pauses: false,
        }
    }

    fn add(&mut self, when: &str) {
        self.add_with("a", when, |_| {});
    }

    fn add_with(&mut self, id: &str, when: &str, change: impl FnOnce(&mut DefinitionExtra)) {
        let new = self.new_one(id, when, change);
        self.tell(Event::Add(Box::new(new))).unwrap();
    }

    /// The agent of the last run of the first one sets up the second one, without asking anybody.
    fn set_up(&mut self, of: &str, id: &str, when: &str, limit: Option<u32>) {
        let work = self.host.find(of).unwrap().runs.front();
        let work = work.map(|run| run.prompt);
        let chain = Some(Chain::default());
        let new = self.new_one(id, when, |extra| extra.limit = limit);
        let new = New { work, chain, ..new };
        self.tell(Event::Add(Box::new(new))).unwrap();
    }

    /// Changes what one has, as a client would.
    fn change(&mut self, id: &str, change: impl FnOnce(&mut AutomationDefinition)) {
        self.try_change(id, change).unwrap();
    }

    /// `work` is the run of the agent that wants this.
    fn run_by_hand(&mut self, id: &str, wish: &str, work: Option<PromptId>) -> Result<(), String> {
        self.tell(Event::Run {
            id: id.into(),
            wish: wish.into(),
            by: None,
            chain: None,
            work,
        })
    }

    fn try_change(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut AutomationDefinition),
    ) -> Result<(), String> {
        let new = self.changed(id, change);
        self.tell(Event::Change(Box::new(new)))
    }

    /// The user says so, also if it has stopped already.
    fn pause(&mut self, id: &str) {
        let new = self.changed(id, |definition| definition.enabled = false);
        let new = New {
            pauses: true,
            ..new
        };
        self.tell(Event::Change(Box::new(new))).unwrap();
    }

    fn changed(&self, id: &str, change: impl FnOnce(&mut AutomationDefinition)) -> New {
        let mut definition = self.host.find(id).unwrap().definition.clone();
        let was_enabled = definition.enabled;
        let look = DefinitionExtra::of(&definition).look;
        change(&mut definition);
        let is_new = DefinitionExtra::of(&definition).look != look;
        New {
            id: id.into(),
            plan: Plan::read(&definition).unwrap(),
            pauses: was_enabled && !definition.enabled,
            definition,
            by: None,
            from: None,
            from_runs_of: None,
            allow_all: None,
            work: None,
            chain: None,
            sent_from: None,
            source: None,
            needs_trust: false,
            printed: is_new.then(|| self.prints.clone().unwrap()),
        }
    }

    /// The user goes on with a failed run in its session, and the host doesn't hear of it.
    fn go_on_in_session(&mut self, run: &Run) {
        let talk = self.talks.get_mut(&run.prompt).unwrap();
        assert!(talk.ended.take().is_some());
        (talk.started, talk.before) = (self.now, *talk.last_cost());
    }

    fn take_up(&mut self, run: &Run) {
        self.go_on_in_session(run);
        self.say(self.how_is(run));
    }

    /// The same for any that has failed.
    fn take_up_one(&mut self, id: &str) {
        let runs = self.host.find(id).into_iter().flat_map(|it| &it.runs);
        // If the host has just died, it may already go on.
        let has_ended = |run: &&Run| {
            let talk = &self.talks[&run.prompt];
            talk.ended.is_some() && !talk.is_taken_over
        };
        let mut failed = runs.filter(|run| run.has_failed()).filter(has_ended);
        if let Some(run) = failed.next().cloned() {
            self.taken_up.insert(run.prompt);
            self.take_up(&run);
        }
    }

    /// The user goes on themselves where a run of this one has failed.
    fn take_over_one(&mut self, id: &str) {
        let runs = self.host.find(id).into_iter().flat_map(|it| &it.runs);
        let is_failure = |ended: &End| matches!(ended, End::Failed { .. });
        let mut failed = runs.filter(|run| {
            let ended = self.talks.get(&run.prompt).map(|talk| talk.ended.as_ref());
            run.has_failed() && ended.flatten().is_some_and(is_failure)
        });
        if let Some(run) = failed.next_back().cloned() {
            let talk = self.talks.get_mut(&run.prompt).unwrap();
            (talk.is_taken_over, talk.wakes) = (true, None);
            self.say(self.how_is(&run));
        }
    }

    /// The clock has no battery, so it begins in 1970. After this time, somebody sets it.
    fn begin_in_1970(&mut self, time: SignedDuration) {
        let before = self.now;
        self.now = Timestamp::UNIX_EPOCH;
        self.other_days += 1;
        self.start();
        self.go_on(time);
        self.now = before + time;
        self.tick();
    }

    fn start(&mut self) {
        self.starts += 1;
        self.is_new_host = true;
        assert!(self.starts < 1_000, "it dies again and again");
        let (all, gone) = (self.disk.all.clone(), self.disk.gone.clone());
        let saved = serde_json::to_string(&Saved { all, gone }).unwrap();
        let saved: Saved = serde_json::from_str(&saved).unwrap();
        // Sessions only keep that in memory.
        self.talks
            .values_mut()
            .for_each(|talk| talk.is_halted = false);
        self.host = Machine::new(saved.all, saved.gone);
        // Whatever the last one hadn't heard yet.
        self.said.clear();
        self.tell(Event::Started(self.costs())).unwrap();
    }

    /// What the sessions have saved about the runs that may have gone on.
    fn costs(&self) -> Vec<(Uuid, Cost)> {
        let runs = self.host.all.iter().flat_map(Automation::to_catch_up);
        let costs = runs.flat_map(|run| {
            let cost = |event| {
                let Event::Heard {
                    from,
                    news: News::Cost { turn, cost, .. },
                    ..
                } = event
                else {
                    return None;
                };
                let session = from.unwrap_or(run.home());
                Some((run.id, Cost::new(session, turn, cost)))
            };
            self.how_is(run).into_iter().filter_map(cost)
        });
        costs.collect()
    }

    fn dies_now(&mut self, death: Death) -> bool {
        self.dies.take_if(|it| *it == death).is_some()
    }

    /// Also lets the host hear what comes of that.
    fn tell(&mut self, event: Event) -> Result<(), String> {
        let told = self.take(event);
        self.say([]);
        told
    }

    /// The host hears everything in the order in which it was said.
    fn say(&mut self, events: impl IntoIterator<Item = Event>) {
        self.said.extend(events);
        while !self.is_deaf
            && let Some(event) = self.said.pop_front()
        {
            self.take(event).unwrap();
        }
    }

    /// Whatever is due next begins, and the host only hears what comes of that after the next thing that happens.
    fn go_deaf(&mut self) {
        self.work();
        let next = self.host.next(self.now).unwrap_or(self.now);
        self.now = next.max(self.now);
        self.work();
        self.is_deaf = true;
        self.tick();
    }

    fn listen(&mut self) {
        self.is_deaf = false;
        self.say([]);
    }

    /// Like the host: it saves first, and then does what follows. If it dies, the next one starts at
    /// once.
    fn take(&mut self, event: Event) -> Result<(), String> {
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
            self.said.extend(heard);
        }
        Ok(())
    }

    fn carry_out(&mut self, action: Action) -> Vec<Event> {
        let run_of = |id: &str, run: Uuid| self.host.find(id)?.run(run).cloned();
        match action {
            Action::Look(_, look) => {
                if let Some(problem) = self.never_looks.clone() {
                    let why = NotLooked::Never(problem);
                    return vec![Event::NotLooked { look, why }];
                }
                self.looks += 1;
                let printed = self.prints.clone();
                vec![Event::Looked { look, printed }]
            }
            Action::Start(id, run) => {
                let Some(run) = run_of(&id, run) else {
                    return Vec::new();
                };
                if self.is_deleted && !run.is_own {
                    return self.how_is(&run);
                }
                let refused = self.refuses.clone().filter(|_| run.missing.is_none());
                let refused = refused.map(News::Refused);
                let refused = match run.by {
                    Some(by) if self.lost == Some(by) => Some(News::TakenBack),
                    _ if self.is_archived && !run.is_own => Some(News::Gone(ARCHIVED.into())),
                    _ => refused,
                };
                if let Some(news) = refused {
                    let (run, from) = (run.id, Some(run.home()));
                    return vec![Event::Heard { run, from, news }];
                }
                let missing = run.missing.clone().map(|message| End::Failed {
                    why: Why::Other,
                    message,
                });
                let is_queued = self.is_busy && !run.is_own;
                let helper = self.agent.helper(self.now);
                let mut helper = helper.filter(|_| !is_queued && missing.is_none());
                let known = self.talks.remove(&run.prompt);
                if let Some(mut old) = known {
                    if old.home == run.home() {
                        self.talks.insert(run.prompt, old);
                    } else {
                        // Whoever works for it goes on.
                        let theirs = old.helper.take_if(|it| it.ended.is_none());
                        helper = theirs.or(helper);
                        self.left.push(old);
                    }
                }
                self.talks.entry(run.prompt).or_insert(Talk {
                    automation: id,
                    is_repair: matches!(run.printed, Some(Err(_))),
                    session: (!run.is_own).then(|| run.session.clone()),
                    home: run.home(),
                    is_queued,
                    started: self.now,
                    turns: vec![(run.prompt, 0)],
                    before: 0,
                    ended: missing,
                    wakes: None,
                    is_woken: false,
                    is_halted: false,
                    is_taken_over: false,
                    helper,
                });
                self.never_two();
                self.how_is(&run)
            }
            Action::Ask(id, run) => {
                let Some(run) = run_of(&id, run) else {
                    return Vec::new();
                };
                let asked: Vec<SessionId> = run.to_ask().collect();
                let is_asked = |event: &Event| match event {
                    Event::Heard { from, .. } => from.is_some_and(|from| asked.contains(&from)),
                    _ => false,
                };
                self.how_is(&run).into_iter().filter(is_asked).collect()
            }
            Action::Resume(id, run) => {
                let Some(run) = run_of(&id, run) else {
                    return Vec::new();
                };
                let talk = self.talks.get_mut(&run.prompt);
                if let Some(talk) = talk.filter(|talk| !talk.is_taken_over) {
                    (talk.ended, talk.is_halted) = (None, false);
                    talk.started = self.now;
                }
                self.how_is(&run)
            }
            Action::Halt(id, run) => {
                let Some(run) = run_of(&id, run) else {
                    return Vec::new();
                };
                // Nothing has begun yet that would have to stop.
                let Some(talk) = self.talks.get_mut(&run.prompt) else {
                    return Vec::new();
                };
                // If the run is over, that only counts for what follows.
                let is_over = talk.ended.is_some();
                talk.is_halted = true;
                talk.ended.get_or_insert_with(at_limit);
                if let Some(helper) = &mut talk.helper {
                    helper.ended.get_or_insert_with(at_limit);
                }
                let news = |event: &Event| match event {
                    // What it has cost is known.
                    Event::Heard { from, news, .. } => {
                        let is_theirs = *from != Some(run.home());
                        !matches!(news, News::Cost { .. }) && (is_theirs || !is_over)
                    }
                    _ => false,
                };
                self.how_is(&run).into_iter().filter(news).collect()
            }
            Action::Lift(id, run) => {
                let Some(run) = run_of(&id, run) else {
                    return Vec::new();
                };
                let it = self.host.find(&id);
                let goes_on = it.is_some_and(|it| it.goes_on_with(&run));
                let Some(talk) = self.talks.get_mut(&run.prompt) else {
                    return Vec::new();
                };
                talk.is_halted = false;
                let Some(helper) = talk.helper.as_mut().filter(|_| goes_on) else {
                    return Vec::new();
                };
                // If the last host has died after this, it's at work already, and says so once more.
                if helper.ended == Some(at_limit()) {
                    (helper.started, helper.before, helper.ended) = (self.now, helper.cost, None);
                }
                let is_theirs = |event: &Event| match event {
                    Event::Heard { from, .. } => *from != Some(run.home()),
                    _ => false,
                };
                self.how_is(&run).into_iter().filter(is_theirs).collect()
            }
            action @ (Action::GiveUp(..) | Action::TidyUp { .. } | Action::Forget { .. }) => {
                self.tidied.push(action);
                Vec::new()
            }
        }
    }

    /// What the session of a run says about it.
    fn how_is(&self, run: &Run) -> Vec<Event> {
        let news = match self.talks.get(&run.prompt) {
            None => vec![News::Gone("Its session was deleted.".into())],
            Some(talk) if talk.is_queued => vec![News::Given(Some(Waits::Turn))],
            Some(talk) => {
                let costs = talk.turns.iter();
                let costs = costs.map(|(turn, cost)| turn_costs(*turn, *cost));
                match &talk.ended {
                    None => costs.chain([News::Given(None)]).collect(),
                    Some(_) if talk.is_taken_over => costs
                        .chain([News::Leaves(false), News::TakenOver])
                        .collect(),
                    Some(how) => costs
                        .chain([
                            News::Leaves(talk.wakes.is_some()),
                            News::Ended {
                                how: how.clone(),
                                said: "That's it.".into(),
                                is_quiet: self.agent.is_quiet,
                            },
                        ])
                        .collect(),
                }
            }
        };
        let helper = self
            .talks
            .get(&run.prompt)
            .and_then(|it| it.helper.as_ref());
        let theirs = helper.into_iter().flat_map(|helper| {
            let news = helper.news().into_iter();
            news.map(|news| (Some(helper.session), news))
        });
        let news = news.into_iter().map(|news| (Some(run.home()), news));
        let heard = theirs.chain(news).map(|(from, news)| {
            let run = run.id;
            Event::Heard { run, from, news }
        });
        heard.collect()
    }

    /// Agents work, and tell what it costs.
    fn work(&mut self) {
        let says_so = std::mem::take(&mut self.is_new_host);
        let mut heard = Vec::new();
        for (prompt, talk) in &mut self.talks {
            if talk.is_queued {
                if !self.is_busy {
                    (talk.is_queued, talk.started) = (false, self.now);
                    let begins = talk.ended.is_none();
                    talk.helper = self.agent.helper(self.now).filter(|_| begins);
                    heard.push((talk.automation.clone(), *prompt));
                }
                continue;
            }
            if let Some(helper) = talk.helper.as_mut().filter(|it| it.ended.is_none()) {
                helper.work(self.now, self.agent.cost);
                heard.push((talk.automation.clone(), *prompt));
            }
            if talk.wakes.take_if(|at| *at <= self.now).is_some() {
                (talk.is_woken, talk.started, talk.before) = (true, self.now, 0);
                talk.turns.push((PromptId::new(), 0));
                talk.ended = talk.is_halted.then(at_limit);
                heard.push((talk.automation.clone(), *prompt));
            }
            if talk.ended.is_some() {
                continue;
            }
            // The clock may have been set back.
            let worked = self.now.duration_since(talk.started);
            let worked = worked.max(SignedDuration::ZERO);
            let is_done = worked >= self.agent.takes;
            let replies = worked.min(self.agent.takes).as_mins() as u64 + u64::from(is_done);
            let more = talk.before + replies * self.agent.cost;
            let last = talk.last_cost();
            if more <= *last && !is_done {
                if says_so {
                    heard.push((talk.automation.clone(), *prompt));
                }
                continue;
            }
            *last = more.max(*last);
            if is_done {
                talk.ended = Some(self.agent.how.clone());
                // Nothing wakes an agent that has failed.
                let leaves = self
                    .agent
                    .leaves
                    .filter(|_| self.agent.how == End::Completed);
                talk.wakes = leaves.map(|time| self.now + time);
            }
            heard.push((talk.automation.clone(), *prompt));
        }
        for (id, prompt) in heard {
            let runs = |it: &Automation| it.runs.iter().find(|run| run.prompt == prompt).cloned();
            if let Some(run) = self.host.find(&id).and_then(runs) {
                self.say(self.how_is(&run));
            }
        }
    }

    fn tick(&mut self) {
        self.take(Event::Tick).unwrap();
        if self.asks_at_once {
            // Nobody has heard yet what came of the tick.
            let mut actions = Vec::new();
            self.host.all.iter().for_each(|it| it.ask(&mut actions));
            for action in actions {
                let said = self.carry_out(action);
                self.said.extend(said);
            }
        }
        self.say([]);
    }

    /// Lets time go by. If somebody works, that's minute by minute.
    fn go_on_until(&mut self, end: Timestamp) {
        self.listen();
        while self.now < end {
            let minute = Timestamp::from_second((self.now.as_second() / 60 + 1) * 60).unwrap();
            let mut talks = self.talks.values();
            let is_wrong = |it: &Automation| it.settled.duration_since(self.now) > FAR_BACK;
            let may_work =
                |it: &Talk| it.ended.is_none() || it.wakes.is_some() || it.helps().is_some();
            let next = match talks.any(may_work) || self.host.all.iter().any(is_wrong) {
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
        self.listen();
        self.work();
        self.now = end;
        self.work();
        self.tick();
    }

    fn never_two(&self) {
        for it in &self.host.all {
            let open = self.talks.iter().filter(|(prompt, talk)| {
                let is_new = !talk.is_woken && !self.taken_up.contains(*prompt);
                talk.automation == it.id && talk.ended.is_none() && is_new
            });
            let open = open.count();
            assert!(open <= 1, "{} runs {open} times at once", it.id);
        }
    }

    /// Never two at once, whatever happens. And whatever costs something has somebody who looks at its limit.
    fn check(&self) {
        self.never_two();
        for (prompt, talk) in &self.talks {
            let is_at_work = talk.ended.is_none() && !talk.is_queued && !self.is_new_host;
            let runs = |it: &'_ Automation| it.runs.iter().find(|it| it.prompt == *prompt).cloned();
            let run = self.host.find(&talk.automation).and_then(runs);
            let is_known = run.as_ref().is_some_and(|run| run.ended.is_none());
            assert!(!is_at_work || is_known, "{} works alone", talk.automation);
            let is_known = talk.helps().is_none_or(|it| {
                let run = run.as_ref().filter(|run| run.started.is_some());
                run.is_none_or(|run| run.helpers.contains(&it) && run.sessions().contains(&it))
            });
            assert!(is_known, "nobody knows of the other agent: {run:?}");
            let own = run.as_ref().filter(|run| run.is_own);
            let is_found = own.is_none_or(|run| run.has_session() || run.home() != talk.home);
            assert!(is_found, "nobody finds its session: {run:?}");
            assert!(run.is_some() || talk.helps().is_none(), "it's forgotten");
        }
    }

    /// Nobody may do anything any more with this right. Where an agent is at work with it, its session stops
    /// that, and says so.
    fn lose_device(&mut self, grant: GrantId) {
        self.lost = Some(grant);
        self.tell(Event::TakeBack(grant)).unwrap();
        let runs = self.host.all.iter().flat_map(|it| &it.runs);
        let theirs = runs.filter(|run| run.by == Some(grant)).cloned();
        for run in theirs.collect::<Vec<_>>() {
            let Some(talk) = self.talks.get_mut(&run.prompt) else {
                continue;
            };
            let was_at_work = talk.ended.is_none();
            talk.ended.get_or_insert(End::Cancelled);
            (talk.is_queued, talk.wakes) = (false, None);
            if let Some(helper) = &mut talk.helper {
                helper.ended.get_or_insert(End::Cancelled);
            }
            let news = Event::Heard {
                run: run.id,
                from: None,
                news: News::TakenBack,
            };
            let heard = self.how_is(&run);
            self.say(heard.into_iter().filter(|_| !was_at_work));
            self.say(was_at_work.then_some(news));
        }
    }

    fn archive(&mut self, is_archived: bool) {
        self.is_archived = is_archived;
        self.move_to(match is_archived {
            true => Whereabouts::InArchive,
            false => Whereabouts::InList,
        });
    }

    fn move_to(&mut self, to: Whereabouts) {
        let session = "one".into();
        self.tell(Event::Moved { session, to }).unwrap();
    }

    /// The user deletes their own session. If an agent is at work there, that ends first.
    fn delete(&mut self) {
        self.is_deleted = true;
        let is_theirs = |talk: &Talk| talk.session.is_some();
        let lost = self.talks.iter().filter(|(_, talk)| is_theirs(talk));
        let at_work = lost.filter(|(_, talk)| talk.ended.is_none() && !talk.is_queued);
        let at_work: Vec<_> = at_work
            .map(|(prompt, talk)| (*prompt, talk.automation.clone()))
            .collect();
        for (prompt, id) in at_work {
            let it = self.host.find(&id).unwrap();
            let run = it
                .runs
                .iter()
                .find(|run| run.prompt == prompt)
                .unwrap()
                .clone();
            self.talks.get_mut(&prompt).unwrap().ended = Some(End::Cancelled);
            self.say(self.how_is(&run));
        }
        self.talks
            .retain(|_, talk| !is_theirs(talk) || talk.ended.is_some());
        self.ask();
    }

    /// If nobody has heard anything for a while.
    fn ask(&mut self) {
        let mut actions = Vec::new();
        self.host.all.iter().for_each(|it| it.ask(&mut actions));
        for action in actions {
            let said = self.carry_out(action);
            self.say(said);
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
    world.begin_in_1970(SignedDuration::from_mins(5));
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
    let only_in_time = |definition: &mut AutomationDefinition| {
        let trigger = &mut definition.triggers[0];
        let ahp_types::state::AutomationTrigger::Schedule(trigger) = trigger else {
            unreachable!()
        };
        trigger.misfire_policy = Some(ahp_types::state::AutomationMisfirePolicy::Skip);
    };
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.change("a", only_in_time);
    world.sleep_until(world.at("2027-01-04T15:30"));
    let left_out = world.one().left_out.clone().unwrap();
    assert_eq!((left_out.count, left_out.why), (3, LeaveReason::Late));
    world.go_on(SignedDuration::from_mins(40));
    assert_eq!(world.times("a"), ["01-04 16:00"]);

    // Without another time, nothing of it is left. But the user should see that it has never come.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    world.change("a", only_in_time);
    world.sleep_until(world.at("2027-01-04T15:30"));
    let it = world.one();
    let left_out = it.left_out.as_ref().map(|it| it.why);
    assert_eq!(left_out, Some(LeaveReason::Late));
    assert!(!it.definition.enabled);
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
    // Asked once more, it's still the same run.
    (0..2).for_each(|_| world.run_by_hand("a", "1", None).unwrap());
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

/// It has stopped because it has only failed. The user repairs something and tries it once. If that's good, they
/// don't have to say anything else.
#[test]
fn a_good_run_is_enough_to_let_it_go_on() {
    let start = || {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.agent.how = failure(Why::Other);
        world
    };
    let repairs = |world: &mut World| {
        world.start();
        world.agent.how = End::Completed;
        world.run_by_hand("a", "1", None).unwrap();
    };
    let state = |world: &World| {
        let it = world.one();
        (it.definition.enabled, it.problem.is_some())
    };
    let mut world = start();
    world.add("every hour");
    world.go_on(SignedDuration::from_hours(20));
    assert_eq!((state(&world), world.talks.len()), ((false, true), 3));
    repairs(&mut world);
    world.go_on(SignedDuration::from_mins(10));
    assert_eq!((state(&world), world.talks.len()), ((true, false), 4));
    // What was due in the meantime is over.
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!(world.talks.len(), 5);

    // What the user has paused stays like that.
    world.change("a", |definition| definition.enabled = false);
    world.run_by_hand("a", "2", None).unwrap();
    world.go_on(SignedDuration::from_hours(3));
    assert_eq!((state(&world), world.talks.len()), ((false, false), 6));

    // If it was only for one time, now it has done that. It doesn't matter whether it has failed then, or was
    // paused.
    for is_paused in [false, true] {
        let mut world = start();
        world.add("today at 13:00");
        world.change("a", |definition| definition.enabled = !is_paused);
        world.go_on(SignedDuration::from_hours(3));
        assert_eq!(state(&world), (false, !is_paused));
        repairs(&mut world);
        world.go_on(SignedDuration::from_mins(10));
        assert_eq!(world.host.find("a"), None);
    }
    // But not if it's still to come.
    let mut world = start();
    world.add("tomorrow at 13:00");
    for wish in ["2", "3", "4"] {
        world.run_by_hand("a", wish, None).unwrap();
        world.go_on(SignedDuration::from_mins(10));
    }
    assert_eq!(state(&world), (false, true));
    repairs(&mut world);
    world.go_on(SignedDuration::from_mins(10));
    assert_eq!(state(&world), (true, false));
    world.go_on(SignedDuration::from_hours(30));
    assert_eq!((world.host.find("a"), world.talks.len()), (None, 5));
}

/// If it has stopped because of something else, a good run doesn't change that. Whoever had set it up may be locked
/// out, for example, and then it could only start for nobody.
#[test]
fn a_good_run_brings_nothing_back_that_has_stopped_for_another_reason() {
    // What has happened before: nothing, it has only failed, its session is in the archive, or a reminder has
    // brought that back.
    for before in ["", "failed", "archived", "brought back"] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        let lost = GrantId::new();
        let mut new = world.new_one("a", "every hour", in_session);
        new.by = Some(lost);
        world.tell(Event::Add(Box::new(new))).unwrap();
        match before {
            "failed" => world.agent.how = failure(Why::Other),
            "archived" | "brought back" => world.archive(true),
            _ => {}
        }
        world.go_on(SignedDuration::from_mins(310));
        if before == "brought back" {
            world.move_to(Whereabouts::BroughtBack);
        }
        world.lose_device(lost);
        world.archive(true);
        world.archive(false);
        let problem = Some(not_any_more(true));
        assert_eq!(world.one().problem, problem, "{before}");
        let count = world.talks.len();
        world.agent.how = End::Completed;
        world.run_by_hand("a", "1", None).unwrap();
        world.go_on(SignedDuration::from_hours(5));
        let it = world.one();
        assert_eq!(
            (it.problem.clone(), it.definition.enabled),
            (problem, false)
        );
        assert_eq!(world.talks.len(), count + 1, "{before}");
    }

    // Here, the host has died before it could save that the device is lost.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let lost = GrantId::new();
    let mut new = world.new_one("a", "every hour", |_| {});
    new.by = Some(lost);
    world.tell(Event::Add(Box::new(new))).unwrap();
    world.dies = Some(Death::BeforeSaving);
    world.lose_device(lost);
    assert_eq!(world.one().problem, None);
    world.go_on(SignedDuration::from_hours(5));
    assert_eq!(world.one().problem, Some(not_any_more(true)));
    assert_eq!(world.one().runs.len(), 1);
}

/// The user has paused it, before or after it has stopped by itself, or while its last run was about to fail. Whatever
/// they do with it or with its session after that, only they let it go on.
#[test]
fn what_is_paused_only_goes_on_if_the_user_wants_that() {
    for before in ["fine", "failed", "archived", "about to fail"] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "every hour", in_session);
        if matches!(before, "failed" | "about to fail") {
            world.agent.how = failure(Why::Other);
        }
        world.go_on(SignedDuration::from_mins(match before {
            "about to fail" => 181,
            _ => 190,
        }));
        if before == "archived" {
            world.archive(true);
        }
        assert_eq!(
            world.one().problem.is_some(),
            before != "fine" && before != "about to fail"
        );
        world.pause("a");
        let is_paused = |world: &World| {
            let it = world.one();
            assert_eq!(
                (it.definition.enabled, &it.problem),
                (false, &None),
                "{before}"
            );
        };
        world.go_on(SignedDuration::from_mins(10));
        is_paused(&world);
        // It fails, and it can't run in the archive. Out of there, it can, and that's good.
        for wish in ["1", "2", "3"] {
            world.run_by_hand("a", wish, None).unwrap();
            world.go_on(SignedDuration::from_mins(10));
            is_paused(&world);
        }
        world.archive(true);
        world.run_by_hand("a", "4", None).unwrap();
        world.archive(false);
        world.agent.how = End::Completed;
        world.run_by_hand("a", "5", None).unwrap();
        world.go_on(SignedDuration::from_mins(10));
        is_paused(&world);
        world.change("a", |definition| definition.enabled = true);
        assert!(world.one().is_on());
    }
}

/// It has come to a limit, its own or the one that it shares, and the user pauses it. When they raise that limit later,
/// they don't say anything about this one.
#[test]
fn a_higher_limit_brings_nothing_back_that_the_user_has_paused() {
    for how in ["own", "single", "shared"] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        let when = match how {
            "single" => "today at 13:00",
            _ => "every day at 13:00",
        };
        world.add_with("a", when, |extra| extra.limit = Some(5));
        let id = match how {
            "shared" => {
                world.agent.takes = SignedDuration::from_mins(3);
                world.go_on_until(world.at("2027-01-04T13:30"));
                world.set_up("a", "b", "every day at 14:00", Some(50));
                "b"
            }
            _ => "a",
        };
        world.agent.takes = SignedDuration::from_mins(20);
        world.go_on_until(world.at("2027-01-04T14:30"));
        let state = |world: &World| {
            let it = world.host.find(id).unwrap();
            let last = it.runs[0].ended.as_ref();
            assert!(last.is_some_and(Ended::is_at_limit), "{how}: {last:?}");
            (it.runs.len(), it.cost_today(world.now).nanos)
        };
        let before = state(&world);
        world.pause(id);
        world.change("a", set_limit(Some(60)));
        world.go_on_until(world.at("2027-01-04T15:00"));
        assert_eq!(state(&world), before, "{how}");

        // Now they say it.
        world.change(id, |definition| definition.enabled = true);
        world.go_on_until(world.at("2027-01-04T15:30"));
        if how == "single" {
            assert_eq!((world.host.find(id), world.talks.len()), (None, 1));
            continue;
        }
        assert_eq!(state(&world), before, "{how}: it comes tomorrow");
        world.change(id, set_limit(Some(70)));
        world.go_on_until(world.at("2027-01-04T16:00"));
        let last = world.host.find(id).unwrap().runs[0].ended.clone();
        assert_eq!(last.unwrap().how, End::Completed, "{how}: they want more");

        // They try it while it's paused, and that's another run. If they want more for this one, it goes on.
        world.pause(id);
        world.agent.takes = SignedDuration::from_mins(70);
        world.run_by_hand(id, "1", None).unwrap();
        world.go_on(SignedDuration::from_mins(1));
        world.pause(id);
        world.go_on_until(world.at("2027-01-04T17:00"));
        let (runs, cost) = state(&world);
        assert_eq!(runs, before.0 + 1);
        world.change(id, set_limit(Some(200)));
        world.go_on_until(world.at("2027-01-04T19:00"));
        let it = world.host.find(id).unwrap();
        assert!(it.cost_today(world.now).nanos > cost, "{how}");
        let last = it.runs[0].ended.as_ref().unwrap();
        assert_eq!((&last.how, it.definition.enabled), (&End::Completed, false));
    }
}

/// The user removes one. It stays for a while, because it pays for a reminder, or an agent is still at work for it.
#[test]
fn what_was_removed_never_starts_again() {
    for what in ["archive", "good run", "higher limit"] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("first", "every day at 13:00", |extra| extra.limit = Some(5));
        world.go_on(SignedDuration::from_mins(70));
        match what {
            // It shares the limit of the first one.
            "higher limit" => {
                world.agent.takes = SignedDuration::from_mins(20);
                world.agent.leaves = Some(SignedDuration::from_hours(9));
                world.set_up("first", "a", "in 1 hour", None);
            }
            _ => world.add_with("a", "every hour", in_session),
        }
        if what == "good run" {
            world.agent.how = failure(Why::Other);
        }
        world.go_on(SignedDuration::from_mins(250));
        if what != "higher limit" {
            world.set_up("a", "reminder", "2027-01-20 at 9:00", None);
        }
        world.agent.how = End::Completed;
        match what {
            "archive" => world.archive(true),
            "good run" => world.run_by_hand("a", "1", None).unwrap(),
            _ => {
                let last = world.one().runs[0].ended.clone().unwrap();
                assert!(last.is_at_limit());
                let run = world.one().runs[0].id;
                hear(&mut world, run, News::Leaves(true));
            }
        }
        world.tell(Event::Remove("a".into())).unwrap();
        let count = |world: &World| {
            let theirs = world.talks.values().filter(|talk| talk.automation == "a");
            theirs.map(Talk::cost).sum::<u64>()
        };
        world.go_on(SignedDuration::from_mins(5));
        let before = count(&world);
        world.archive(false);
        world.change("first", set_limit(Some(100)));
        world.go_on(SignedDuration::from_hours(8));
        assert_eq!(count(&world), before, "{what}");
    }
}

/// Its only run has failed. The user tries it once more, and while the agent is at work, they also let the first one
/// go on, or give it more.
#[test]
fn a_single_one_has_one_run_at_a_time_whatever_the_user_wants() {
    let turn_on = |it: &mut AutomationDefinition| it.enabled = true;
    let changes: [&dyn Fn(&mut AutomationDefinition); 2] = [&turn_on, &set_limit(None)];
    for change in changes {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.agent.how = failure(Why::Other);
        world.add_with("a", "today at 13:00", |extra| extra.limit = Some(10));
        world.go_on(SignedDuration::from_hours(3));
        world.agent.how = End::Completed;
        world.run_by_hand("a", "1", None).unwrap();
        world.change("a", change);
        world.check();
        assert_eq!(world.one().under_way().count(), 1);
        world.go_on(SignedDuration::from_mins(10));
        assert_eq!((world.host.find("a"), world.talks.len()), (None, 2));
    }
}

/// The user archives the session where it goes on, and later they want it back.
#[test]
fn what_repeats_in_a_session_stops_and_goes_on_with_it() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let there = |extra: &mut DefinitionExtra| extra.session = Some("ahp-session:/one".into());
    for (id, when) in [("a", "every hour"), ("paused", "every hour")] {
        world.add_with(id, when, there);
    }
    world.change("paused", |definition| definition.enabled = false);
    world.add_with("reminder", "tomorrow at 9:00", there);
    world.add_with("elsewhere", "every hour", |_| {});
    let state = |world: &World| {
        ["a", "paused", "reminder", "elsewhere"].map(|id| {
            let it = world.host.find(id).unwrap();
            (it.definition.enabled, it.problem.is_some())
        })
    };
    let (on, off, stopped) = ((true, false), (false, false), (false, true));
    assert_eq!(state(&world), [on, off, on, on]);
    world.archive(true);
    assert_eq!(state(&world), [stopped, off, on, on]);
    let problem = world.one().problem.clone().unwrap();
    assert!(problem.starts_with("Its session is archived."), "{problem}");
    world.go_on_until(world.at("2027-01-04T15:30"));
    world.start();
    world.archive(false);
    assert_eq!(state(&world), [on, off, on, on]);
    // What was due in the meantime is over.
    assert_eq!(world.times("a"), [""; 0]);
    world.go_on_until(world.at("2027-01-04T16:30"));
    assert_eq!(world.times("a"), ["01-04 16:00"]);

    // It had stopped for another reason before that.
    world.agent.how = failure(Why::Other);
    world.go_on_until(world.at("2027-01-04T20:30"));
    world.archive(true);
    world.archive(false);
    assert_eq!(state(&world)[0], stopped);

    // They've repaired it and try it, but put its session away before that's through. So it's fine again, but only goes
    // on with the session.
    world.agent.how = End::Completed;
    world.run_by_hand("a", "1", None).unwrap();
    world.archive(true);
    world.go_on(SignedDuration::from_mins(10));
    assert!(world.one().runs[0].ended.is_some());
    assert_eq!(world.one().problem.as_deref(), Some(ARCHIVED));
    world.archive(false);
    assert_eq!(state(&world)[0], on);
}

/// It has failed twice, and by its next time, its session is in the archive. That's no failure of the automation, so it
/// says what has happened, and goes on with the session like any other.
#[test]
fn an_archived_session_is_no_failure() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.how = failure(Why::Other);
    world.add_with("a", "every hour", in_session);
    world.go_on_until(world.at("2027-01-04T14:30"));
    let run = due(&mut world, "2027-01-04T15:00");
    hear(&mut world, run, News::Gone(ARCHIVED.into()));
    let it = world.one();
    assert_eq!((it.problem.as_deref(), it.failures), (Some(ARCHIVED), 2));
    world.archive(false);
    assert!(world.one().definition.enabled);
}

/// A reminder has brought the session back, and the user decides about it once more. What repeats there says what
/// counts now.
#[test]
fn what_a_reminder_has_brought_back_can_go_once_more() {
    let brought_back = || {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "every hour", in_session);
        world.archive(true);
        world.move_to(Whereabouts::BroughtBack);
        assert_eq!(world.one().problem.as_deref(), Some(BROUGHT_BACK));
        world
    };
    let mut world = brought_back();
    // That's where it is already.
    world.move_to(Whereabouts::InList);
    assert_eq!(world.one().problem.as_deref(), Some(BROUGHT_BACK));
    world.archive(true);
    assert_eq!(world.one().problem.as_deref(), Some(ARCHIVED));
    world.archive(false);
    assert!(world.one().definition.enabled && world.one().problem.is_none());

    let mut world = brought_back();
    world.move_to(Whereabouts::Nowhere(Lost::default()));
    assert_eq!(world.one().problem.as_deref(), Some(DELETED));
}

/// The user of this computer has set it up. On a laptop, somebody tells its agent what to do instead, and then the
/// laptop is locked out. That ends this run, and nothing else.
#[test]
fn a_device_that_has_only_said_something_does_not_stop_an_automation() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    let run = due(&mut world, "2027-01-04T13:00");
    for news in [News::By(None), News::Given(None), News::TakenBack] {
        hear(&mut world, run, news);
    }
    let it = world.one();
    assert_eq!(it.runs[0].ended.as_ref().unwrap().how, End::Cancelled);
    assert!(it.definition.enabled && it.problem.is_none());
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
    let run = world.one().under_way().next().unwrap();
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

/// Until now, its session has told nobody that it has failed, because it was going to try again. By then, others
/// have used up what it had left.
#[test]
fn an_outage_that_ends_at_the_limit_is_told() {
    for has_waited in [false, true] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(5));
        let run = due(&mut world, "2027-01-04T13:00");
        if has_waited {
            hear(&mut world, run, failed(Why::Outage));
        }
        let from = Some(SessionId::new());
        let news = costs(5 * CREDIT);
        let heard = Event::Heard { run, from, news };
        world.host.step(world.now, heard).unwrap();
        let actions = hear(&mut world, run, ended(at_limit()));
        let expected = Action::GiveUp("a".into(), run);
        assert_eq!(actions.contains(&expected), has_waited, "{actions:?}");
        assert_eq!(world.one().under_way().count(), 0);
        // The next host says it once more, because the last one may not have got to do so.
        let actions = world
            .host
            .step(world.now, Event::Started(Vec::new()))
            .unwrap();
        assert!(actions.contains(&expected));
    }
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
    assert!(world.one().under_way().next().is_some());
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
    assert!(world.host.find("b").unwrap().under_way().next().is_some());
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
    assert_eq!(world.one().cost_today(world.now).nanos, 12 * CREDIT);
    let left_out = world.one().left_out.clone().unwrap();
    assert_eq!(left_out.why, LeaveReason::Limit);
    assert!(world.one().definition.enabled);
    assert_eq!(world.one().failures, 0);
    let wish = "1".into();
    let by_hand = Event::Run {
        id: "a".into(),
        wish,
        by: None,
        chain: None,
        work: None,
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
    assert_eq!(world.one().under_way().next(), None);
    world.change("a", set_limit(Some(20)));
    assert!(world.one().under_way().next().is_some());
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!(world.one().cost_today(world.now).nanos, 20 * CREDIT);

    // The next day is a new one.
    world.go_on_until(world.at("2027-01-05T00:09"));
    let runs = world.talks.len();
    world.go_on(SignedDuration::from_hours(2));
    assert_eq!(world.one().cost_today(world.now).nanos, 20 * CREDIT);
    assert!(world.talks.len() > runs);

    world.change("a", set_limit(None));
    world.go_on(SignedDuration::from_hours(5));
    assert!(world.one().cost_today(world.now).nanos > 100 * CREDIT);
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
        assert_eq!(world.one().under_way().next(), None);
        world.change("a", change);
        let limit = world.one().plan.as_ref().unwrap().limit;
        let is_higher = limit == Some(3 * CREDIT);
        assert_eq!(world.one().under_way().next().is_some(), is_higher);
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
        world.one().cost_today(world.at("2027-01-04T13:00")).nanos,
        10 * CREDIT
    );
    assert_eq!(world.talks.len(), 1);
    // On another day, "go on" is enough.
    world.change("a", |definition| definition.enabled = true);
    world.go_on(SignedDuration::from_hours(48));
    assert_eq!(
        world.one().cost_today(world.at("2027-01-06T13:00")).nanos,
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
    assert_eq!(
        (world.talks.len(), world.one().under_way().next()),
        (1, None)
    );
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
    assert!(world.one().under_way().next().is_some());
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
        chain: None,
        work: None,
    };
    assert!(world.tell(wish).is_err(), "nobody finds it any more");
    // The next host knows of it, too.
    world.start();
    world.go_on(SignedDuration::from_hours(3));
    let talks: Vec<_> = world.talks.values().collect();
    let [talk] = talks[..] else {
        panic!("it has started again");
    };
    assert!(talk.cost() < 7 * CREDIT, "{}", talk.cost());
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
        assert_eq!(
            world.one().cost_today(world.now).nanos,
            9 * CREDIT,
            "{death:?}"
        );
    }
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.how = End::Failed {
        why: Why::Outage,
        message: "There's no connection.".into(),
    };
    world.add("today at 13:00");
    world.go_on(SignedDuration::from_mins(90));
    let run = world.one().under_way().next().unwrap().id;
    let news = News::Ended {
        how: world.agent.how.clone(),
        said: String::new(),
        is_quiet: false,
    };
    let (now, ended) = (
        world.now + PATIENCE,
        Event::Heard {
            run,
            from: None,
            news,
        },
    );
    let expected = [Action::GiveUp("a".into(), run)];
    assert_eq!(world.host.step(now, ended).unwrap(), expected);
    let mut next = Machine::new(world.host.all.clone(), world.host.gone.clone());
    let again = next.step(now, Event::Started(Vec::new())).unwrap();
    assert_eq!(again[..1], expected);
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
            let heard = Event::Heard {
                run,
                from: None,
                news,
            };
            world.host.step(world.now, heard).unwrap()
        };
        let says_why = heard(&mut world, news.clone());
        if let News::Refused(problem) = &news {
            // So that the user finds it, its session says so, if that's possible at all.
            assert_eq!(says_why, [Action::Start("a".into(), run)]);
            let missing = world.one().runs[0].missing.as_ref();
            assert_eq!(missing, Some(problem));
            // Somebody has asked again in between.
            assert_eq!(heard(&mut world, news.clone()), []);
            assert!(world.one().runs[0].ended.is_none());
            assert_eq!(heard(&mut world, News::Unsaid(problem.clone())), []);
        }
        let (it, now) = (world.one().clone(), world.now);
        match index {
            // It waits for the session, and then tries again.
            0 => {
                assert!(it.under_way().next().is_some());
                world.now = now + SHORTEST_PAUSE;
                let again = world.host.step(world.now, Event::Tick).unwrap();
                assert_eq!(again, [Action::Start("a".into(), run)]);
                let end = News::Ended {
                    how: End::Completed,
                    said: String::new(),
                    is_quiet: false,
                };
                heard(&mut world, News::Given(None));
                heard(&mut world, end);
                world.now = now;
            }
            // If the user has deleted the session of one run, the next one gets another.
            index => assert_eq!((it.failures, it.definition.enabled), (index as u32, true)),
        }
    }
}

/// Its folder is gone, for example. That's a failure like any other, so there's a session that says so, and each
/// one is told only once, whenever the host dies.
#[test]
fn whatever_cannot_begin_says_so_in_a_session() {
    let problem = "There's no such folder.";
    let deaths = [None, Some(Death::AfterSaving), Some(Death::AfterDoing)];
    for (death, asks_at_once) in deaths.into_iter().flat_map(|it| [(it, false), (it, true)]) {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add("every hour");
        world.refuses = Some(problem.into());
        world.asks_at_once = asks_at_once;
        for hour in 1..=3 {
            world.dies = death;
            world.go_on(SignedDuration::from_hours(1));
            assert_eq!(
                (world.talks.len(), world.one().failures),
                (hour, hour as u32)
            );
            world.check();
        }
        let it = world.one();
        let has_said = |run: &Run| world.talks[&run.prompt].ended.clone();
        for run in &it.runs {
            assert!(run.has_failed() && run.is_own, "{run:?}");
            let message = problem.to_owned();
            let why = Why::Other;
            assert_eq!(has_said(run), Some(End::Failed { why, message }));
        }
        let stopped = it.problem.as_deref().unwrap();
        assert!(stopped.ends_with(problem), "{stopped}");

        // The user goes on with it where they've read that. So it's a run like any other from then on.
        let run = it.runs[0].clone();
        world.refuses = None;
        world.take_up(&run);
        let run = world.one().run(run.id).unwrap();
        assert!(run.ended.is_none() && run.missing.is_none(), "{run:?}");
        world.go_on(SignedDuration::from_mins(10));
        let it = world.one();
        assert!(it.definition.enabled && it.problem.is_none(), "{it:?}");
    }
}

/// The user doesn't trust its folder any more, so its command doesn't run there without a question. It stops at
/// once, and they find out why.
#[test]
fn a_command_that_may_not_look_any_more_is_told_too() {
    let problem = "You don't trust that folder.";
    for (when, once, by_hand) in [
        ("every hour", false, false),
        ("every hour", false, true),
        ("every 10 minutes", true, false),
    ] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", when, |extra| {
            (extra.look, extra.once) = (Some("list-issues".into()), once);
        });
        world.never_looks = Some(problem.into());
        match by_hand {
            true => world.run_by_hand("a", "1", None).unwrap(),
            false => world.go_on(SignedDuration::from_hours(1)),
        }
        world.go_on(SignedDuration::from_hours(3));
        let it = world.one();
        assert_eq!((it.runs.len(), world.talks.len()), (1, 1), "{when}");
        assert_eq!(it.problem.as_deref(), Some(problem), "{when}");
        assert!(it.runs[0].has_failed() && !it.is_on(), "{when}: {it:?}");
        // If somebody lets it go on right there, the agent has to know that nobody has looked.
        let prompt = prompt::of(it, &it.runs[0]).unwrap();
        let texts = prompt.message.parts.iter().map(|part| match part {
            Part::Text(text) => text.as_str(),
            Part::Image { .. } | Part::File { .. } => unreachable!("it only has words"),
        });
        let text = texts.collect::<Vec<_>>().join("\n");
        assert_eq!(prompt.missing.as_deref(), Some(problem));
        assert!(
            text.contains("it couldn't:\nlist-issues\nSo nobody knows."),
            "{text}"
        );
        assert_eq!(
            text.contains("`sepulkit automation remove a`"),
            once,
            "{text}"
        );

        // They do again. So it goes on looking, and what has only said that isn't news any more.
        let session = it.runs[0].session.clone();
        world.never_looks = None;
        world.tidied.clear();
        world.change("a", |definition| definition.enabled = true);
        let is_outdated = true;
        assert_eq!(
            world.tidied,
            [Action::TidyUp {
                session,
                is_outdated
            }]
        );
        world.go_on(SignedDuration::from_hours(1));
        assert!(world.looks > 0 && world.talks.len() == 1, "{when}");
        world.prints = Ok("#1".into());
        world.go_on(SignedDuration::from_hours(1));
        assert_eq!(
            (world.talks.len(), world.host.find("a").is_none()),
            (2, once)
        );
    }
    // Whoever has deleted its session or put it away is done with what repeats there.
    for problem in [ARCHIVED, DELETED] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "every hour", |extra| {
            in_session(extra);
            extra.look = Some("list-issues".into());
        });
        world.never_looks = Some(problem.into());
        world.go_on(SignedDuration::from_hours(2));
        assert_eq!((world.talks.len(), world.one().runs.len()), (0, 0));
        assert_eq!(world.one().problem.as_deref(), Some(problem));
        // An earlier version hasn't noted that it needs another place.
        assert_eq!(world.one().lost.is_some(), problem == DELETED);
        world.disk.all[0].lost = None;
        world.start();
        assert_eq!(world.one().lost.is_some(), problem == DELETED);
    }
}

/// A reminder should have come there. So it comes in a new session, where it can go on, and where its old one has
/// worked.
#[test]
fn what_only_comes_once_does_not_get_lost_with_its_session() {
    for looks in [false, true] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        let when = if looks {
            "every 10 minutes"
        } else {
            "today at 13:00"
        };
        world.add_with("a", when, |extra| {
            in_session(extra);
            (extra.once, extra.look) = (true, looks.then(|| "is-it-through".into()));
        });
        // An agent had chosen that folder, and it's still no choice of the user.
        let sent_from = SentFrom {
            folder: Some("/shop".into()),
        };
        let lost = Lost {
            folder: Some("/work".into()),
            sent_from: Some(sent_from),
            ..Lost::default()
        };
        world.is_deleted = true;
        world.never_looks = Some(DELETED.into());
        world.move_to(Whereabouts::Nowhere(lost.clone()));
        assert!(world.one().definition.enabled);
        world.go_on(SignedDuration::from_hours(3));
        let it = world.one();
        assert_eq!(it.runs.len(), 1);
        let run = it.runs[0].clone();
        assert!(run.is_own && run.has_failed(), "{run:?}");
        assert_eq!(run.missing.as_deref(), Some(NOWHERE));
        let problem = if looks { DELETED } else { NOWHERE };
        assert_eq!(it.problem.as_deref(), Some(problem));
        assert_eq!(it.lost, Some(lost));
        world.take_up(&run);
        world.go_on(SignedDuration::from_mins(10));
        assert_eq!(world.talks.len(), 1);
        // If nobody has looked, that run says nothing about what it waits for.
        assert_eq!(world.host.find("a").is_some(), looks);
        assert!(!looks || world.one().problem.is_some());
    }
}

#[test]
fn only_what_nobody_needs_is_cleared_up() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.agent.is_quiet = true;
    world.go_on(SignedDuration::from_mins(150));
    let first = world.one().runs[1].session.clone();
    let tidy_up = |session: &str| Action::TidyUp {
        session: session.to_owned(),
        is_outdated: false,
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

/// A repair of the user is worth nothing if the reminder comes in a year.
#[test]
fn a_single_time_never_comes_back_a_year_later() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("tomorrow at 18:00");
    world.change("a", |definition| definition.enabled = false);
    world.go_on(SignedDuration::from_hours(48));
    let go_on = |definition: &mut AutomationDefinition| definition.enabled = true;
    let before = world.host.clone();
    let problem = world.try_change("a", go_on).unwrap_err();
    assert!(
        problem.contains("it was due yesterday at 18:00"),
        "{problem}"
    );
    assert_eq!(world.host, before);
    // With another one, it can go on.
    world.change("a", |definition| {
        let now = "2027-01-06T12:00:00+01:00[Europe/Berlin]".parse().unwrap();
        let when = When::read("today at 13:00", &now).unwrap();
        shared::set_when(definition, &when, false);
    });
    world.go_on(SignedDuration::from_mins(30));
    assert_eq!(world.talks.len(), 0, "it's still paused");
    world.change("a", go_on);
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!((world.talks.len(), world.host.find("a")), (1, None));
}

/// Its folder was missing, for example. Whoever has repaired that wants it now.
#[test]
fn what_could_not_begin_begins_when_the_user_wants_it() {
    for (when, look) in [
        ("today at 13:00", None),
        ("every 10 minutes", Some("is-it-through".to_owned())),
    ] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", when, |extra| {
            (extra.look, extra.once) = (look, true);
        });
        world.prints = Ok("It's through.".into());
        world.refuses = Some("There's no such folder.".into());
        world.go_on(SignedDuration::from_mins(70));
        assert_eq!(world.talks.len(), 1);
        let it = world.one();
        assert_eq!(it.problem.as_deref(), Some("There's no such folder."));
        let (first, old) = (it.runs[0].prompt, it.runs[0].session.clone());
        // A higher limit brings no folder back, so nobody has to hear that a second time.
        world.change("a", set_limit(None));
        assert!(!world.one().is_under_way());
        world.refuses = None;
        world.tidied.clear();
        world.change("a", |definition| definition.enabled = true);
        // It hasn't begun before, so it does so now. Where it has only said that, nobody needs to look any more.
        assert_eq!((world.talks.len(), world.left.len()), (1, 1));
        let run = &world.one().runs[0];
        assert!(run.prompt == first && run.session != old, "{run:?}");
        let session = old;
        let is_outdated = true;
        assert_eq!(
            world.tidied,
            [Action::TidyUp {
                session,
                is_outdated
            }]
        );
        world.go_on(SignedDuration::from_hours(2));
        assert_eq!((world.talks.len(), world.host.find("a")), (1, None));
    }
}

/// Another agent still works for a run when the session goes away where that was waiting. Whatever that one costs still
/// counts for the same run, wherever it begins then.
#[test]
fn who_works_for_a_run_is_not_forgotten_when_it_begins_elsewhere() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "today at 13:00", |extra| {
        in_session(extra);
        extra.limit = Some(30);
    });
    let run = due(&mut world, "2027-01-04T13:00");
    let other = SessionId::new();
    let theirs = |world: &mut World, news| {
        let (from, session) = (Some(other), run);
        let run = session;
        world
            .host
            .step(world.now, Event::Heard { run, from, news })
            .unwrap()
    };
    hear(&mut world, run, News::Given(None));
    theirs(&mut world, News::Leaves(true));
    hear(&mut world, run, News::Given(Some(Waits::Turn)));
    let prompt = world.one().runs[0].prompt;
    let begins = [Action::Start("a".into(), run)];
    assert_eq!(hear(&mut world, run, News::Gone(DELETED.into())), begins);
    let failure = End::Failed {
        why: Why::Other,
        message: NOWHERE.into(),
    };
    hear(&mut world, run, ended(failure));
    let again = go_on(&mut world);
    assert_eq!(again.last(), begins.first());
    let it = &world.one().runs[0];
    assert_eq!((it.prompt, &it.helpers[..]), (prompt, &[other][..]));
    let turn = PromptId::new();
    let cost = 30 * CREDIT;
    let halts = theirs(&mut world, turn_costs(turn, cost));
    assert_eq!(halts, [Action::Halt("a".into(), run)]);
}

/// The device that has started it is locked out, so a run is over and would have to begin anew. Another agent still works
/// for it, so somebody asks how that's going. If the user lets it begin at that moment, its own session must not have been
/// asked: it has never heard of the new prompt, and that would look like the end of it.
#[test]
fn nobody_asks_a_session_that_a_run_has_yet_to_begin_in() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    let run = due(&mut world, "2027-01-04T13:00");
    let other = SessionId::new();
    hear(&mut world, run, News::Given(None));
    hear(&mut world, run, News::Leaves(true));
    let (from, news) = (Some(other), News::Leaves(true));
    let heard = Event::Heard { run, from, news };
    world.host.step(world.now, heard).unwrap();
    let asked = |world: &World| {
        let run = &world.one().runs[0];
        let home = run.home();
        let is_home = |session| session == home;
        run.to_ask().map(is_home).collect::<Vec<_>>()
    };
    assert_eq!(asked(&world), [false, true]);
    hear(&mut world, run, News::TakenBack);
    assert_eq!(asked(&world), [false]);
    let begins = [Action::Start("a".into(), run)];
    assert_eq!(go_on(&mut world), begins);
    assert_eq!(asked(&world), [false, true]);
}

/// Its file is damaged, for example. The new session has to say whose problem that is.
#[test]
fn a_session_that_can_take_nothing_is_told_in_another_one() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "today at 13:00", in_session);
    let run = due(&mut world, "2027-01-04T13:00");
    let damaged = || "Its file is damaged.".into();
    let begins = [Action::Start("a".into(), run)];
    assert_eq!(hear(&mut world, run, News::Refused(damaged())), begins);
    // Somebody has asked twice before it was heard.
    assert_eq!(hear(&mut world, run, News::Refused(damaged())), []);
    assert_eq!(world.one().runs[0].session, "one");
    assert_eq!(hear(&mut world, run, News::Unsaid(damaged())), begins);
    let it = &world.one().runs[0];
    let expected = "The session where this should have gone on can't take it. Its file is damaged.";
    assert_eq!((it.missing.as_deref(), it.is_own), (Some(expected), true));
    // That's the last one.
    assert_eq!(hear(&mut world, run, News::Unsaid(damaged())), []);
    assert!(world.one().runs[0].ended.is_some());
}

#[test]
fn at_its_limit_go_on_does_not_mean_next_year() {
    let start = || {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.agent.takes = SignedDuration::from_mins(8);
        world.agent.cost = 3 * CREDIT;
        world.add_with("a", "today at 13:00", |extra| extra.limit = Some(5));
        world.go_on(SignedDuration::from_hours(3));
        world
    };
    let mut world = start();
    // By now, it has cost 6, so with a limit of 6 there's nothing left either.
    for limit in [5, 6] {
        let go_on = |definition: &mut AutomationDefinition| {
            set_limit(Some(limit))(definition);
            definition.enabled = true;
        };
        let problem = world.try_change("a", go_on).unwrap_err();
        let expected = format!("its limit of {limit} credits a day. Raise that first");
        assert!(problem.contains(&expected), "{problem}");
        assert!(world.one().problem.is_some());
    }
    world.change("a", |definition| {
        set_limit(Some(100))(definition);
        definition.enabled = true;
    });
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!((world.talks.len(), world.host.find("a")), (1, None));

    // On the next day, somebody wants it at another time. So the old run is over.
    let mut world = start();
    world.go_on(SignedDuration::from_hours(20));
    let now = world.now.to_zoned(world.zone.clone());
    let evening = When::read("today at 18:00", &now).unwrap();
    world.change("a", |definition| {
        shared::set_when(definition, &evening, false);
        definition.enabled = true;
    });
    world.go_on(SignedDuration::from_hours(6));
    assert_eq!(world.talks.len(), 1);
    assert_eq!(world.one().problem, None);
    world.agent.takes = SignedDuration::from_mins(2);
    world.go_on(SignedDuration::from_hours(6));
    assert_eq!((world.talks.len(), world.host.find("a")), (2, None));
}

/// "Look again every hour from now on", says the agent of a reminder.
#[test]
fn a_single_one_can_become_one_that_repeats() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    world.go_on(SignedDuration::from_mins(61));
    assert!(world.one().under_way().next().is_some());
    // The client sends what it knows: its only run has switched it off.
    let now = world.now.to_zoned(world.zone.clone());
    let hourly = When::read("every hour", &now).unwrap();
    world.change("a", |definition| {
        assert!(!definition.enabled);
        shared::set_when(definition, &hourly, false);
    });
    world.go_on(SignedDuration::from_hours(3));
    assert_eq!(world.talks.len(), 4);
    assert!(world.one().definition.enabled);
}

/// The window may show a button for that, or an agent wants to be sure.
#[test]
fn whoever_lets_it_go_on_while_it_is_at_work_gets_no_second_run() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(30);
    world.prints = Ok("It's through.".into());
    world.add_with("a", "every 2 minutes", |extra| {
        (extra.look, extra.once) = (Some("is-it-through".into()), true);
    });
    world.go_on(SignedDuration::from_mins(5));
    world.change("a", |definition| definition.enabled = true);
    assert!(!world.one().definition.enabled);
    world.go_on(SignedDuration::from_hours(3));
    assert_eq!((world.talks.len(), world.host.find("a")), (1, None));
}

/// Somebody has answered on Monday what an agent wanted to know on Friday, and then the network is gone for
/// a moment.
#[test]
fn an_outage_begins_when_it_begins() {
    let mut world = World::new("2027-01-01T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_hours(70);
    world.agent.cost = 0;
    world.add("today at 13:00");
    world.go_on(SignedDuration::from_hours(70));
    let outage = End::Failed {
        why: Why::Outage,
        message: "There's no connection.".into(),
    };
    world.agent.how = outage;
    world.go_on(SignedDuration::from_mins(61));
    let run = world.one().under_way().next().unwrap();
    assert_eq!(run.waits, Some(Waits::Trouble));
    assert_eq!(run.again, Some(world.at("2027-01-04T11:10")));
    world.agent.how = End::Completed;
    world.agent.takes = SignedDuration::from_mins(2);
    world.go_on(SignedDuration::from_mins(15));
    assert_eq!((world.talks.len(), world.host.find("a")), (1, None));
    assert_eq!(world.tidied, [], "nobody had to hear of it");
}

/// The session shows the failure with a button. Whoever clicks on that shouldn't get around the limit
/// without knowing it.
#[test]
fn a_run_that_is_taken_up_in_its_session_still_counts() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let broken = End::Failed {
        why: Why::Other,
        message: "It's broken.".into(),
    };
    world.agent.how = broken.clone();
    world.agent.takes = SignedDuration::from_mins(5);
    world.add_with("a", "every hour", |extra| extra.limit = Some(60));
    world.go_on_until(world.at("2027-01-04T13:10"));
    let first = world.one().runs[0].clone();
    assert!(first.has_failed());
    assert_eq!(world.one().cost_today(world.now).nanos, 6 * CREDIT);

    // Until it's over, the next one doesn't begin.
    world.agent.how = End::Completed;
    world.agent.takes = SignedDuration::from_mins(90);
    world.take_up(&first);
    world.go_on_until(world.at("2027-01-04T14:01"));
    let it = world.one();
    assert_eq!((it.runs.len(), it.under_way().count()), (1, 1));
    let left_out = it.left_out.clone().unwrap();
    assert_eq!(left_out.why, LeaveReason::Running);
    assert_eq!(it.cost_today(world.now).nanos, 57 * CREDIT);
    world.go_on_until(world.at("2027-01-04T14:30"));
    let it = world.one();
    assert_eq!((it.runs.len(), it.under_way().count()), (1, 0));
    assert_eq!(it.cost_today(world.now).nanos, 60 * CREDIT);

    // Also if there's a newer one by then. What comes of the old one says nothing about the automation.
    world.agent.takes = SignedDuration::from_mins(2);
    world.go_on_until(world.at("2027-01-05T00:30"));
    let newest = world.one().runs[0].id;
    assert_ne!(newest, first.id);
    world.agent.how = broken;
    world.agent.takes = SignedDuration::from_mins(20);
    world.take_up(&first);
    world.go_on_until(world.at("2027-01-05T00:55"));
    let it = world.one();
    assert_eq!((it.runs[0].id, it.failures), (newest, 0));
    assert_eq!(it.cost_today(world.now).nanos, (3 + 21) * CREDIT);

    // Whoever does that while a new one is at work wants both.
    world.agent.how = End::Completed;
    world.agent.takes = SignedDuration::from_mins(10);
    world.go_on_until(world.at("2027-01-05T01:05"));
    world.taken_up.insert(first.prompt);
    world.take_up(&first);
    assert_eq!(world.one().under_way().count(), 2);
    world.go_on_until(world.at("2027-01-05T01:30"));
    let it = world.one();
    assert_eq!(it.under_way().count(), 0);
    assert_eq!(it.cost_today(world.now).nanos, (3 + 21 + 2 * 11) * CREDIT);
}

/// If the host dies right after the session has gone on, the next one finds that out.
#[test]
fn the_next_host_knows_what_was_taken_up() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.how = End::Failed {
        why: Why::Outage,
        message: "There's no connection.".into(),
    };
    world.agent.takes = SignedDuration::from_mins(5);
    world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(10));
    world.go_on_until(world.at("2027-01-06T11:00"));
    let run = world.one().runs[0].clone();
    assert!(run.has_failed(), "it was given up");
    world.agent.takes = SignedDuration::from_mins(50);
    world.go_on_in_session(&run);
    world.start();
    world.go_on(SignedDuration::from_mins(40));
    assert_eq!(world.one().cost_today(world.now).nanos, 10 * CREDIT);

    // It only asks about the newest one. But if an old one costs something, it goes on.
    world.agent.how = End::Completed;
    world.agent.takes = SignedDuration::from_mins(5);
    world.go_on_until(world.at("2027-01-07T14:00"));
    assert_ne!(world.one().runs[0].id, run.id);
    world.go_on_in_session(&run);
    world.start();
    world.go_on(SignedDuration::from_mins(2));
    let old = world.one().run(run.id).unwrap();
    assert!(old.ended.is_none(), "{old:?}");
    assert_eq!(world.one().cost_today(world.now).nanos, (6 + 2) * CREDIT);
}

/// A look can take two minutes. By then, somebody else may have taken over the automation.
#[test]
fn only_what_it_is_about_ends_with_a_look() {
    let lost = GrantId::new();
    for (by, stops) in [(None, false), (Some(lost), true)] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        let mut new = world.new_one("a", "every hour", |extra| {
            extra.look = Some("list-issues".into());
        });
        new.by = by;
        world.tell(Event::Add(Box::new(new))).unwrap();
        // The device wants to see something now, and then it's locked out.
        let run = Event::Run {
            id: "a".into(),
            wish: "1".into(),
            by: Some(lost),
            chain: None,
            work: None,
        };
        let actions = world.host.step(world.now, run).unwrap();
        let [Action::Look(_, look)] = actions[..] else {
            panic!("{actions:?}");
        };
        let refuse = |world: &mut World, look| {
            let why = NotLooked::NoRight("It may not do that.".into());
            let refused = Event::NotLooked { look, why };
            world.host.step(world.now, refused).unwrap();
        };
        // Nobody waits for this one any more.
        refuse(&mut world, Uuid::now_v7());
        assert!(world.one().look.is_some());
        refuse(&mut world, look);
        let it = world.one();
        assert_eq!((it.look.is_some(), it.under_way().count()), (false, 0));
        assert_eq!(it.definition.enabled, !stops);
        assert_eq!(it.problem.is_some(), stops);
    }
}

/// A small computer without a battery for its clock may wait for the right time for longer than ten
/// minutes.
#[test]
fn nothing_is_used_up_if_the_clock_is_wrong_for_long() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("tomorrow at 18:00");
    world.add_with("b", "every day at 9:00", |_| {});
    world.go_on(SignedDuration::from_hours(24));
    assert_eq!(world.times("b"), ["01-05 09:00"]);
    world.begin_in_1970(SignedDuration::from_mins(20));
    assert_eq!(world.times("a"), [""; 0]);
    assert_eq!(world.times("b"), ["01-05 09:00"]);
    world.go_on(SignedDuration::from_hours(24));
    assert_eq!(world.host.find("a"), None);
    assert_eq!(world.times("b"), ["01-05 09:00", "01-06 09:00"]);
    assert_eq!(world.talks.len(), 3);
}

/// The session may already be taking the prompt at this moment.
#[test]
fn whoever_removes_it_while_it_starts_does_not_get_rid_of_the_limit_either() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", |extra| extra.limit = Some(5));
    world.now = world.at("2027-01-04T13:00");
    let start = world.host.step(world.now, Event::Tick).unwrap();
    let [Action::Start(_, run)] = start[..] else {
        panic!("{start:?}");
    };
    let now = world.now;
    let mut step = |event| world.host.step(now, event).unwrap();
    step(Event::Remove("a".into()));
    let heard = |news| Event::Heard {
        run,
        from: None,
        news,
    };
    step(heard(News::Given(None)));
    let halt = step(heard(costs(5 * CREDIT)));
    assert_eq!(halt, [Action::Halt("a".into(), run)]);

    // If the host dies in between, the next one only wants to know whether it runs.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.now = world.at("2027-01-04T13:00");
    world.host.step(world.now, Event::Tick).unwrap();
    world
        .host
        .step(world.now, Event::Remove("a".into()))
        .unwrap();
    let mut next = Machine::new(world.host.all.clone(), world.host.gone.clone());
    let actions = next.step(world.now, Event::Started(Vec::new())).unwrap();
    assert!(matches!(actions[..], [Action::Ask(..)]), "{actions:?}");
}

/// The user presses "Run now" and then changes where it runs, while its command still looks.
#[test]
fn a_run_goes_where_the_automation_goes_now() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", |extra| {
        extra.look = Some("list-issues".into());
    });
    let run = Event::Run {
        id: "a".into(),
        wish: "1".into(),
        by: None,
        chain: None,
        work: None,
    };
    let actions = world.host.step(world.now, run).unwrap();
    let mut new = world.new_one("a", "every hour", |extra| {
        extra.look = Some("list-issues".into());
        extra.session = Some("ahp-session:/one".into());
    });
    new.printed = Some(String::new());
    let again = world.host.step(world.now, Event::Change(Box::new(new)));
    let again = again.unwrap();
    let ([Action::Look(_, old)], [Action::Look(_, look)]) = (&actions[..], &again[..]) else {
        panic!("{actions:?} {again:?}");
    };
    assert_ne!(old, look);
    let (look, printed) = (*look, Ok(String::new()));
    let looked = Event::Looked { look, printed };
    let started = world.host.step(world.now, looked).unwrap();
    assert!(matches!(started[..], [Action::Start(..)]), "{started:?}");
    let run = &world.one().runs[0];
    assert_eq!((run.session.as_str(), run.is_own), ("one", false));
}

/// While it waits for the network, no agent works that could be stopped.
#[test]
fn a_lost_device_ends_what_waits_for_the_network() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let lost = GrantId::new();
    let mut new = world.new_one("a", "today at 13:00", |_| {});
    new.by = Some(lost);
    world.tell(Event::Add(Box::new(new))).unwrap();
    world.agent.how = End::Failed {
        why: Why::Outage,
        message: "There's no connection.".into(),
    };
    world.go_on(SignedDuration::from_mins(65));
    assert!(world.one().is_on(), "the user has to hear of it");
    world.tell(Event::TakeBack(lost)).unwrap();
    assert_eq!(world.one().problem, Some(not_any_more(true)));
    world.agent.how = End::Completed;
    world.go_on(SignedDuration::from_hours(3));
    assert!(world.one().runs[0].ended.is_some());
    // Somebody else can take it over, and answers for it from then on.
    world.change("a", |definition| definition.enabled = true);
    assert_eq!(world.one().runs[0].by, None);
    world.go_on(SignedDuration::from_mins(10));
    assert_eq!((world.talks.len(), world.host.find("a")), (1, None));
}

/// The disk is full, for example.
#[test]
fn a_run_has_patience_with_trouble_but_not_for_ever() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    world.now = world.at("2027-01-04T13:00");
    world.host.step(world.now, Event::Tick).unwrap();
    let run = world.one().runs[0].id;
    let trouble = |world: &mut World| {
        let news = News::Trouble("The disk is full.".into());
        let heard = Event::Heard {
            run,
            from: None,
            news,
        };
        assert_eq!(world.host.step(world.now, heard).unwrap(), []);
    };
    trouble(&mut world);
    world.now += SignedDuration::from_hours(23);
    trouble(&mut world);
    let it = world.one();
    let expected = (None, Some(Waits::Trouble));
    assert_eq!((it.problem.clone(), it.runs[0].waits), expected);
    // Until then, somebody asks again every now and then.
    let mut asked = Vec::new();
    it.ask(&mut asked);
    assert_eq!(asked, [Action::Start("a".into(), run)]);
    world.now += SignedDuration::from_hours(1);
    trouble(&mut world);
    assert_eq!(world.one().problem.as_deref(), Some("The disk is full."));
    world.host.step(world.now, Event::Tick).unwrap();
    world.change("a", |definition| definition.enabled = true);
    world.go_on(SignedDuration::from_mins(10));
    assert_eq!((world.talks.len(), world.host.find("a")), (1, None));
}

/// Other clients can say until when it goes on.
#[test]
fn what_was_missed_before_its_end_still_comes() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.change("a", |definition| {
        let end = serde_json::json!([{ "kind": "afterDate", "date": "2027-01-04T14:30:00Z" }]);
        definition.disable_conditions = serde_json::from_value(end).unwrap();
    });
    world.sleep_until(world.at("2027-01-04T20:10"));
    assert_eq!(world.times("a"), ["01-04 15:00 late"]);
    world.go_on(SignedDuration::from_hours(5));
    assert_eq!(world.times("a").len(), 1);
    assert_eq!(
        (world.one().definition.enabled, world.one().due),
        (false, None)
    );
    let go_on = |definition: &mut AutomationDefinition| definition.enabled = true;
    let problem = world.try_change("a", go_on).unwrap_err();
    assert!(problem.starts_with("Its time is over."), "{problem}");
}

/// Tells the host something about a run, without the world around it.
fn hear(world: &mut World, run: Uuid, news: News) -> Vec<Action> {
    let heard = Event::Heard {
        run,
        from: None,
        news,
    };
    world.host.step(world.now, heard).unwrap()
}

/// Its first run is due. Nobody has carried out anything of it yet.
fn due(world: &mut World, at: &str) -> Uuid {
    world.now = world.at(at);
    let actions = world.host.step(world.now, Event::Tick).unwrap();
    let [Action::Start(_, run)] = actions[..] else {
        panic!("{actions:?}");
    };
    run
}

/// Nothing says why a turn hasn't ended if its session can't be read. So the automation has to.
#[test]
fn a_run_with_trouble_ends_with_a_reason_and_not_because_of_an_old_one() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Given(None));
    let full = || News::Trouble("The disk is full.".into());
    hear(&mut world, run, full());
    // For a while, everything is fine.
    world.now += SignedDuration::from_hours(23);
    hear(&mut world, run, costs(CREDIT));
    assert_eq!(world.one().runs[0].waits, None);
    world.now += SignedDuration::from_hours(2);
    hear(&mut world, run, full());
    assert!(world.one().runs[0].ended.is_none());
    world.now += SignedDuration::from_hours(24);
    hear(&mut world, run, full());
    world.host.step(world.now, Event::Tick).unwrap();
    assert_eq!(world.one().problem.as_deref(), Some("The disk is full."));
}

/// Its session is busy, so nobody has begun with it.
#[test]
fn whoever_removes_a_run_that_waits_does_not_get_it_later() {
    for is_removed_before in [false, true] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add("every hour");
        let run = due(&mut world, "2027-01-04T13:00");
        let remove = |world: &mut World| {
            let remove = Event::Remove("a".into());
            world.host.step(world.now, remove).unwrap();
        };
        if is_removed_before {
            remove(&mut world);
        }
        hear(&mut world, run, News::Busy);
        if !is_removed_before {
            assert!(world.one().runs[0].again.is_some());
            remove(&mut world);
        }
        world.go_on(SignedDuration::from_hours(1));
        assert_eq!((world.talks.len(), world.host.find("a")), (0, None));
    }
}

/// The user has chosen another place, because the first one wasn't there any more. And however often
/// they've tried something in between, it's still the one that they mean with "Go on".
#[test]
fn a_run_that_could_not_begin_is_kept_and_goes_where_the_automation_goes_now() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    world.refuses = Some("There's no such folder.".into());
    world.go_on(SignedDuration::from_mins(70));
    let first = world.one().runs[0].clone();
    assert!(first.is_own && first.ended.is_some());
    for count in 0..30 {
        let wish = Event::Run {
            id: "a".into(),
            wish: count.to_string(),
            by: None,
            chain: None,
            work: None,
        };
        world.tell(wish).unwrap();
    }
    world.refuses = None;
    world.change("a", |definition| {
        let extra = DefinitionExtra {
            session: Some("ahp-session:/one".into()),
            ..DefinitionExtra::of(definition)
        };
        extra.put_into(definition);
        definition.enabled = true;
    });
    let run = world.one().run(first.id).unwrap();
    assert_eq!((run.session.as_str(), run.is_own), ("one", false));
    assert_eq!(world.talks[&run.prompt].session.as_deref(), Some("one"));
}

/// Somebody lets the last run go on, on the page or in its session, while the command looks whether there's
/// something for the next one.
#[test]
fn no_second_run_comes_from_a_look_when_the_last_one_goes_on() {
    for is_in_session in [false, true] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.agent.takes = SignedDuration::from_mins(8);
        world.add_with("a", "every day at 13:00", |extra| {
            extra.look = Some("list-issues".into());
            extra.limit = Some(2);
        });
        world.prints = Ok("#5".into());
        world.go_on_until(world.at("2027-01-05T12:00"));
        let run = world.one().runs[0].id;
        assert!(world.one().runs[0].has_failed());
        world.now = world.at("2027-01-05T13:00");
        let look = world.host.step(world.now, Event::Tick).unwrap();
        let [Action::Look(_, look)] = look[..] else {
            panic!("{look:?}");
        };
        match is_in_session {
            true => drop(hear(&mut world, run, News::Given(None))),
            false => {
                let new = world.new_one("a", "every day at 13:00", |extra| {
                    extra.look = Some("list-issues".into());
                    extra.limit = Some(50);
                });
                let new = New {
                    printed: None,
                    ..new
                };
                let change = Event::Change(Box::new(new));
                let goes_on = world.host.step(world.now, change).unwrap();
                let id = || "a".to_owned();
                assert_eq!(
                    goes_on,
                    [Action::Lift(id(), run), Action::Resume(id(), run)]
                );
            }
        }
        let looked = Event::Looked {
            look,
            printed: Ok("#6".into()),
        };
        assert_eq!(world.host.step(world.now, looked).unwrap(), []);
        assert_eq!(world.one().under_way().count(), 1);
    }
}

/// The page says why a reminder has stopped, but not any more when it goes on.
#[test]
fn a_run_that_goes_on_is_no_problem_any_more() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(8);
    world.add_with("a", "today at 13:00", |extra| extra.limit = Some(3));
    world.go_on(SignedDuration::from_hours(2));
    assert!(world.one().problem.is_some());
    let run = world.one().runs[0].clone();
    world.go_on_until(world.at("2027-01-05T10:00"));
    world.agent.takes = SignedDuration::from_mins(2);
    world.take_up(&run);
    assert_eq!(world.one().problem, None);
    world.go_on(SignedDuration::from_mins(10));
    assert_eq!((world.talks.len(), world.host.find("a")), (1, None));
}

/// The host has died before it could hear that somebody had taken up a run, and by now that's over. So its
/// session won't say anything any more.
#[test]
fn the_next_host_asks_what_has_come_of_the_last_failure() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.how = End::Failed {
        why: Why::Other,
        message: "It's broken.".into(),
    };
    world.add("every day at 13:00");
    world.go_on(SignedDuration::from_hours(2));
    let run = world.one().runs[0].clone();
    let talk = world.talks.get_mut(&run.prompt).unwrap();
    *talk.last_cost() += 7 * CREDIT;
    talk.ended = Some(End::Completed);
    world.start();
    let ended = world.one().runs[0].ended.clone().unwrap();
    assert_eq!(ended.how, End::Completed);
    let cost = world.one().cost_today(world.now).nanos;
    assert_eq!(cost, run.cost + 7 * CREDIT);

    // If it's still at work, what it costs is enough to know that.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    let run = due(&mut world, "2027-01-04T13:00");
    let failed = News::Ended {
        how: End::Failed {
            why: Why::Other,
            message: "It's broken.".into(),
        },
        said: String::new(),
        is_quiet: false,
    };
    hear(&mut world, run, costs(CREDIT));
    hear(&mut world, run, failed);
    hear(&mut world, run, costs(CREDIT));
    assert_eq!(world.one().under_way().count(), 0);
    hear(&mut world, run, costs(2 * CREDIT));
    assert_eq!(world.one().under_way().count(), 1);
    assert_eq!(world.one().cost_today(world.now).nanos, 2 * CREDIT);
}

/// Something may cost more after the turn, while the run waits or when it's over. That changes nothing about it.
#[test]
fn what_comes_late_only_costs_something() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    let run = due(&mut world, "2027-01-04T13:00");
    let late = |cost| News::Cost {
        turn: PromptId(Uuid::from_u128(1)),
        cost: Price::credits(cost),
        is_late: true,
    };
    hear(&mut world, run, costs(CREDIT));
    hear(&mut world, run, News::Given(Some(Waits::Command)));
    hear(&mut world, run, late(2 * CREDIT));
    assert_eq!(world.one().runs[0].waits, Some(Waits::Command));
    hear(&mut world, run, ended(End::Completed));
    hear(&mut world, run, late(3 * CREDIT));
    assert_eq!(world.one().under_way().count(), 0);
    assert_eq!(world.one().cost_today(world.now).nanos, 3 * CREDIT);
}

/// Two automations could start each other for ever, each time in a new session. So a run that an agent
/// starts by hand goes back to where that one comes from, also if the user has said yes to all others.
#[test]
fn a_run_goes_back_to_whoever_wanted_it() {
    let chain = |level| {
        let root = Some(Uuid::from_u128(1));
        let asked_in = None;
        Some(Chain {
            root,
            level,
            asked_in,
        })
    };
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let new = world.new_one("a", "every hour", |_| {});
    let new = New {
        work: None,
        chain: chain(1),
        ..new
    };
    world.tell(Event::Add(Box::new(new))).unwrap();
    let wish = Event::Run {
        id: "a".into(),
        wish: "1".into(),
        by: None,
        chain: chain(2),
        work: None,
    };
    world.tell(wish).unwrap();
    world.go_on(SignedDuration::from_mins(61));
    let runs = world.one().runs.iter();
    let chains: Vec<_> = runs.map(|run| run.chain).collect();
    assert_eq!(chains, [chain(1), chain(2)]);
}

/// Somebody tries it out while it waits for something, and gives it another command in the meantime. What
/// that one prints at once is for later.
#[test]
fn a_new_command_does_not_start_a_second_run() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(30);
    world.add_with("a", "every 10 minutes", |extra| {
        (extra.look, extra.once) = (Some("is-it-through".into()), true);
    });
    let wish = Event::Run {
        id: "a".into(),
        wish: "1".into(),
        by: None,
        chain: None,
        work: None,
    };
    world.tell(wish).unwrap();
    world.prints = Ok("It's through.".into());
    world.change("a", |definition| {
        let extra = DefinitionExtra {
            look: Some("is-it-really-through".into()),
            ..DefinitionExtra::of(definition)
        };
        extra.put_into(definition);
    });
    assert_eq!(world.one().under_way().count(), 1);
    world.go_on(SignedDuration::from_hours(2));
    assert_eq!((world.talks.len(), world.host.find("a")), (2, None));
}

/// It has a single time, and an end. When its time came, somebody was just trying it out, and that takes
/// longer than until its end.
#[test]
fn what_has_to_wait_at_its_time_comes_after_its_end() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(30);
    world.add("today at 13:00");
    world.change("a", |definition| {
        let end = serde_json::json!([{ "kind": "afterDate", "date": "2027-01-04T12:05:00Z" }]);
        definition.disable_conditions = serde_json::from_value(end).unwrap();
    });
    world.go_on(SignedDuration::from_mins(55));
    let wish = Event::Run {
        id: "a".into(),
        wish: "1".into(),
        by: None,
        chain: None,
        work: None,
    };
    world.tell(wish).unwrap();
    world.go_on(SignedDuration::from_mins(20));
    assert_eq!(world.talks.len(), 1);
    world.go_on(SignedDuration::from_hours(2));
    assert_eq!((world.talks.len(), world.host.find("a")), (2, None));
}

/// The agent has left something in the background that did nothing for a long time, so nobody waits for it
/// any more. But then it ends, and the agent goes on with it.
#[test]
fn a_run_that_is_woken_after_its_end_still_counts() {
    let ended = |how| News::Ended {
        how,
        said: "It hangs.".into(),
        is_quiet: false,
    };
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", |extra| extra.limit = Some(5));
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, costs(3 * CREDIT));
    hear(&mut world, run, ended(End::Completed));
    assert_eq!(world.one().under_way().count(), 0);
    hear(&mut world, run, News::Given(None));
    hear(&mut world, run, costs(4 * CREDIT));
    world.now = world.at("2027-01-04T14:00");
    assert_eq!(world.host.step(world.now, Event::Tick).unwrap(), []);
    let left_out = world.one().left_out.clone().unwrap();
    assert_eq!(left_out.why, LeaveReason::Running);
    let halt = hear(&mut world, run, costs(5 * CREDIT));
    assert_eq!(halt, [Action::Halt("a".into(), run)]);
    assert_eq!(world.one().cost_today(world.now).nanos, 5 * CREDIT);

    // What only runs once is gone after that, but not in the middle of it.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Given(None));
    hear(&mut world, run, ended(End::Completed));
    hear(&mut world, run, News::Given(None));
    world.host.step(world.now, Event::Tick).unwrap();
    assert_eq!(world.one().under_way().count(), 1);
    hear(&mut world, run, ended(End::Completed));
    world.host.step(world.now, Event::Tick).unwrap();
    assert_eq!(world.host.find("a"), None);

    // The user has stopped this one. So whatever comes there is theirs.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Given(None));
    hear(&mut world, run, ended(End::Cancelled));
    hear(&mut world, run, News::Given(None));
    assert_eq!(world.one().under_way().count(), 0);
}

/// Otherwise, the two would ask each other as fast as they can, and for ever.
#[test]
fn a_run_that_cannot_go_on_with_a_higher_limit_ends() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", |extra| extra.limit = Some(1));
    let run = due(&mut world, "2027-01-04T13:00");
    let at_limit = || News::Ended {
        how: End::Failed {
            why: Why::Limit,
            message: "It has reached its limit.".into(),
        },
        said: String::new(),
        is_quiet: false,
    };
    hear(&mut world, run, costs(CREDIT));
    // The limit becomes higher just before it ends.
    let new = world.new_one("a", "every hour", |extra| extra.limit = Some(9));
    let change = Event::Change(Box::new(new));
    let lift = [Action::Lift("a".into(), run)];
    assert_eq!(world.host.step(world.now, change).unwrap(), lift);
    let resume = [Action::Resume("a".into(), run)];
    assert_eq!(hear(&mut world, run, at_limit()), resume);
    hear(&mut world, run, costs(2 * CREDIT));
    assert_eq!(hear(&mut world, run, at_limit()), resume);
    // Nothing came of that.
    assert_eq!(hear(&mut world, run, at_limit()), []);
    assert_eq!(world.one().under_way().count(), 0);
}

/// Its agent has left something in the background, so nobody has to do anything about it.
#[test]
fn a_run_that_waits_for_a_command_is_still_at_work() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, costs(CREDIT));
    hear(&mut world, run, News::Given(Some(Waits::Command)));
    world.now += SignedDuration::from_hours(30);
    assert_eq!(world.host.step(world.now, Event::Tick).unwrap(), []);
    let it = world.one();
    let left_out = it.left_out.as_ref().map(|it| (it.count, it.why));
    assert_eq!(left_out, Some((30, LeaveReason::Running)));
    assert_eq!(it.runs[0].waits, Some(Waits::Command));
    hear(&mut world, run, News::Given(None));
    assert_eq!(world.one().runs[0].waits, None);
}

/// Its agent has started something that did nothing for a long time, so nobody waits for that any more.
/// But it can still wake the agent. The user doesn't have to see the automation until then.
#[test]
fn what_a_run_has_left_counts_for_its_limit_as_long_as_it_can_go_on() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.leaves = Some(SignedDuration::from_hours(5));
    world.agent.cost = 2 * CREDIT;
    world.add_with("a", "today at 13:00", |extra| extra.limit = Some(10));
    world.go_on_until(world.at("2027-01-04T14:00"));
    let is_shown = |world: &World| world.host.find("a").is_some_and(Automation::is_visible);
    assert!(!is_shown(&world) && world.one().runs[0].leaves);
    // The next host knows that, too, and nobody gets another one with this name.
    world.start();
    let again = world.new_one("a", "tomorrow at 13:00", |_| {});
    let again = world.tell(Event::Run {
        id: again.id,
        wish: "1".into(),
        by: None,
        chain: None,
        work: None,
    });
    assert!(again.is_err());
    world.agent.leaves = None;
    world.agent.takes = SignedDuration::from_hours(1);
    world.go_on_until(world.at("2027-01-04T20:00"));
    let talk = world.talks.values().next().unwrap();
    assert_eq!((&talk.ended, talk.cost()), (&Some(at_limit()), 10 * CREDIT));
    // The user reads about its limit, so they have to find it, and can let it go on.
    assert!(is_shown(&world) && world.one().problem.is_some());
    world.agent.takes = SignedDuration::from_mins(3);
    world.change("a", set_limit(Some(100)));
    world.go_on(SignedDuration::from_mins(10));
    let talk = world.talks.values().next().unwrap();
    assert_eq!(talk.ended, Some(End::Completed));
    assert_eq!(world.host.find("a"), None);

    // The user stops it, or writes something there. So it can't go on any more.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Leaves(true));
    hear(&mut world, run, ended(End::Completed));
    world.host.step(world.now, Event::Tick).unwrap();
    let mut actions = Vec::new();
    world.one().ask(&mut actions);
    assert_eq!(actions, [Action::Ask("a".into(), run)]);
    assert!(
        world
            .host
            .next(world.now)
            .is_none_or(|next| next > world.now)
    );
    hear(&mut world, run, News::Leaves(false));
    assert_eq!(world.host.next(world.now), Some(world.now));
    world.host.step(world.now, Event::Tick).unwrap();
    assert_eq!(world.host.find("a"), None);
}

/// Each turn says what it has cost in all, and everything counts once, wherever it was.
#[test]
fn everything_counts_that_was_done_for_a_run() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", |extra| extra.limit = Some(10));
    let run = due(&mut world, "2027-01-04T13:00");
    let other = SessionId(Uuid::from_u128(7));
    let turn = |number| PromptId(Uuid::from_u128(number));
    let tell = |world: &mut World, from, number, credits| {
        let news = turn_costs(turn(number), credits * CREDIT);
        let heard = Event::Heard { run, from, news };
        let actions = world.host.step(world.now, heard).unwrap();
        let run = &world.one().runs[0];
        assert_eq!(world.one().cost_today(world.now).nanos, run.cost);
        (run.cost / CREDIT, !actions.is_empty())
    };
    // Two turns, and an agent that it has started in another session. The same number of a turn can
    // come up in both.
    assert_eq!(tell(&mut world, None, 1, 2), (2, false));
    assert_eq!(tell(&mut world, None, 1, 2), (2, false));
    assert_eq!(tell(&mut world, None, 2, 1), (3, false));
    assert_eq!(tell(&mut world, Some(other), 1, 4), (7, false));
    // Something comes late, or once more after a restart.
    assert_eq!(tell(&mut world, None, 1, 1), (7, false));
    // Whoever reaches the limit, all of them stop.
    assert_eq!(tell(&mut world, Some(other), 1, 7), (10, true));
    assert!(world.one().runs[0].sessions().contains(&other));
    assert_eq!(world.one().runs[0].sessions().len(), 2);

    // The other one still works when the run is over. That costs something, but it isn't the run.
    hear(&mut world, run, ended(End::Completed));
    assert_eq!(tell(&mut world, Some(other), 2, 1), (11, true));
    let news = News::Given(None);
    let from = Some(other);
    let heard = Event::Heard { run, from, news };
    world.host.step(world.now, heard).unwrap();
    assert_eq!(world.one().under_way().count(), 0);
}

/// Nobody knows what a reply has cost that had to end early. So what's shown must not look exact, wherever it
/// counts. For the limit, that makes no difference.
#[test]
fn an_estimate_stays_one() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(10));
    let a = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, a, costs(CREDIT));
    world.set_up("a", "b", "today at 14:00", None);
    let b = due(&mut world, "2027-01-04T14:00");
    let state = |world: &World| {
        ["a", "b"].map(|id| {
            let it = world.host.find(id).unwrap();
            let today = it.plan.as_ref().unwrap().day(world.now);
            let is_estimate = it.estimated.contains(&today);
            assert_eq!(is_estimate, it.runs[0].is_estimate, "{id}");
            (it.cost_today(world.now).nanos / CREDIT, is_estimate)
        })
    };
    assert_eq!(state(&world), [(1, false), (0, false)]);
    let estimate = |cost| News::Cost {
        turn: PromptId(Uuid::from_u128(1)),
        cost: Price {
            is_estimate: true,
            ..Price::credits(cost)
        },
        is_late: false,
    };
    hear(&mut world, b, estimate(3 * CREDIT));
    assert_eq!(state(&world), [(4, true), (3, true)]);
    assert_eq!(
        hear(&mut world, b, estimate(9 * CREDIT)).len(),
        2,
        "both stop"
    );

    // The next day begins without.
    hear(&mut world, a, ended(at_limit()));
    hear(&mut world, b, ended(at_limit()));
    world.now = world.at("2027-01-05T13:00");
    let actions = world.host.step(world.now, Event::Tick).unwrap();
    let Some(&Action::Start(_, next)) = actions.last() else {
        panic!("{actions:?}");
    };
    hear(&mut world, next, costs(CREDIT));
    let it = world.host.find("a").unwrap();
    let run = it.run(next).unwrap();
    assert_eq!((it.estimated.len(), run.is_estimate), (1, false));
}

/// One limit is enough for both. The user reads what he has paid to whom, also after a restart.
#[test]
fn dollars_count_for_the_limit_and_stay_dollars() {
    let costs = |cents: u64, is_dollars| News::Cost {
        turn: PromptId(Uuid::from_u128(if is_dollars { 1 } else { 2 })),
        cost: match is_dollars {
            true => Price::dollars(cents as f64 / 100.0),
            false => Price::credits(cents * CREDIT),
        },
        is_late: false,
    };
    for (own, limit) in [(0, "$0.10"), (3, "10 credits")] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(10));
        let a = due(&mut world, "2027-01-04T13:00");
        world.set_up("a", "b", "today at 14:00", None);
        let b = due(&mut world, "2027-01-04T14:00");
        let state = |world: &World| {
            ["a", "b"].map(|id| {
                let it = world.host.find(id).unwrap();
                let cost = it.cost_today(world.now);
                assert_eq!(cost, it.runs[0].price(), "{id}");
                (cost.nanos / CREDIT, cost.in_dollars / CREDIT)
            })
        };
        hear(&mut world, a, costs(own, false));
        assert_eq!(hear(&mut world, b, costs(4, true)), []);
        assert_eq!(state(&world), [(own + 4, 4), (4, 4)]);

        let saved = serde_json::to_string(&world.host.all).unwrap();
        world.host = Machine::new(serde_json::from_str(&saved).unwrap(), Gone::default());
        world.host.share_limits(world.now);
        assert_eq!(hear(&mut world, b, costs(4, true)), []);
        assert_eq!(state(&world), [(own + 4, 4), (4, 4)]);

        assert_eq!(hear(&mut world, b, costs(10 - own, true)).len(), 2);
        assert_eq!(state(&world), [(10, 10 - own), (10 - own, 10 - own)]);
        let messages = ["a", "b"].map(|id| {
            let it = world.host.find(id).unwrap();
            it.reached_limit(world.now).unwrap().message.to_string()
        });
        let expected = [
            format!("The automation \"a\" has reached its limit of {limit} a day."),
            format!(
                "The automation \"b\" shares the limit of \"a\" of {limit} a day, and that's used up."
            ),
        ];
        assert_eq!(messages, expected);
    }
}

/// The agent of a run sets up something for later, and nobody is asked about that. So the automation pays for it,
/// also for what the agent of that one sets up. They share its limit, and whoever reaches it, all of them stop.
#[test]
fn whatever_a_run_sets_up_by_itself_shares_its_limit() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(10));
    let a = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, a, costs(CREDIT));
    let mut next = |of: &str, id: &str, at: &str, limit| {
        world.set_up(of, id, &format!("today at {at}"), limit);
        due(&mut world, &format!("2027-01-04T{at}"))
    };
    let b = next("a", "b", "14:00", None);
    let c = next("b", "c", "15:00", Some(2));
    let d = next("c", "d", "16:00", Some(50));
    let ids = ["a", "b", "c", "d"];
    let state = |world: &World| {
        ids.map(|id| {
            let it = world.host.find(id).unwrap();
            let left = it.left(world.now).unwrap().0;
            (it.cost_today(world.now).nanos / CREDIT, left / CREDIT)
        })
    };
    // The same once more changes nothing.
    for _ in 0..2 {
        assert_eq!(hear(&mut world, b, costs(2 * CREDIT)), []);
        assert_eq!(hear(&mut world, d, costs(4 * CREDIT)), []);
    }
    assert_eq!(state(&world), [(7, 3), (2, 3), (0, 2), (4, 3)]);
    assert_eq!(world.one().runs[0].cost, 7 * CREDIT);
    let halt = |id: &str, run| Action::Halt(id.to_owned(), run);
    let message = |world: &World, id: &str| {
        let it = world.host.find(id).unwrap();
        it.reached_limit(world.now).unwrap().message.to_string()
    };
    // This one also has a smaller limit of its own.
    assert_eq!(hear(&mut world, c, costs(2 * CREDIT)), [halt("c", c)]);
    let own = |id: &str, limit: u32| {
        format!("The automation \"{id}\" has reached its limit of {limit} credits a day.")
    };
    assert_eq!(message(&world, "c"), own("c", 2));
    assert_eq!(state(&world), [(9, 1), (2, 1), (2, 0), (4, 1)]);
    let halts = hear(&mut world, b, costs(3 * CREDIT));
    assert_eq!(halts, [halt("a", a), halt("b", b), halt("d", d)]);
    for (id, run) in [("a", a), ("b", b), ("c", c), ("d", d)] {
        let expected = match id {
            "a" => own("a", 10),
            "c" => own("c", 2),
            _ => format!(
                "The automation \"{id}\" shares the limit of \"a\" of 10 credits a day, and that's used up."
            ),
        };
        assert_eq!(message(&world, id), expected);
        hear(&mut world, run, ended(at_limit()));
    }

    // The user has more to give, so all of them go on, except for the one that has used up its own.
    let more = world.changed("a", set_limit(Some(20)));
    let actions = world.host.step(world.now, Event::Change(Box::new(more)));
    let expected = [("a", a), ("b", b), ("d", d)].into_iter();
    let expected = expected.flat_map(|(id, run)| {
        let id = id.to_owned();
        [Action::Lift(id.clone(), run), Action::Resume(id, run)]
    });
    assert_eq!(actions.unwrap(), expected.collect::<Vec<_>>());
    hear(&mut world, a, costs(12 * CREDIT));
    hear(&mut world, d, ended(at_limit()));
    // Or they give one of them a limit of its own. From then on, that one is theirs.
    let own = world.changed("d", set_limit(Some(6)));
    let actions = world.host.step(world.now, Event::Change(Box::new(own)));
    let expected = [Action::Lift("d".into(), d), Action::Resume("d".into(), d)];
    assert_eq!(actions.unwrap(), expected);
    let state = state(&world);
    assert_eq!((state[0], state[3]), ((21, 0), (4, 2)));
    let halts = hear(&mut world, d, costs(6 * CREDIT));
    assert_eq!(halts, [Action::Halt("d".into(), d)]);
    assert_eq!(world.one().cost_today(world.now).nanos, 21 * CREDIT);
}

/// The agent of a run is alone. So it can change a lot, but what may be used up is for the user to say. And what
/// they've decided something about is theirs.
#[test]
fn only_the_user_says_what_may_be_used_up() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(10));
    world.add_with("users", "today at 20:00", |extra| extra.limit = Some(5));
    let a = due(&mut world, "2027-01-04T13:00");
    let work = Some(world.one().runs[0].prompt);
    for id in ["renamed", "paused", "raised", "wanted", "left"] {
        world.set_up("a", id, "today at 19:00", Some(5));
    }
    let change = |world: &mut World, id: &str, work, change: &dyn Fn(&mut AutomationDefinition)| {
        let new = world.changed(id, change);
        let new = Event::Change(Box::new(New { work, ..new }));
        world.host.step(world.now, new)
    };
    let turn = |is_on| move |it: &mut AutomationDefinition| it.enabled = is_on;
    let rename = |it: &mut AutomationDefinition| it.title.push('!');
    // Where it's still yesterday, nothing would be used up yet.
    let go_west = |it: &mut AutomationDefinition| {
        let zone = Some("Pacific/Pago_Pago".into());
        let extra = DefinitionExtra {
            zone,
            ..DefinitionExtra::of(it)
        };
        extra.put_into(it);
    };
    let is_shared = |world: &World, id: &str| world.host.find(id).unwrap().payer.is_some();

    // Without a question, it can't give anybody more, neither itself nor others.
    for id in ["a", "users", "left"] {
        let refused = world.host.clone();
        let error = change(&mut world, id, work, &go_west).unwrap_err();
        assert!(error.starts_with("Only the user can change its time zone"));
        world.host = refused;
        for more in [Some(11), None] {
            let refused = world.host.clone();
            let error = change(&mut world, id, work, &set_limit(more)).unwrap_err();
            assert_eq!(error, "Only the user can raise this limit.");
            world.host = refused;
        }
        change(&mut world, id, work, &set_limit(Some(4))).unwrap();
        change(&mut world, id, work, &rename).unwrap();
    }
    assert!(is_shared(&world, "left"));
    assert!(!is_shared(&world, "users") && !is_shared(&world, "a"));

    change(&mut world, "renamed", None, &rename).unwrap();
    assert!(!is_shared(&world, "renamed"));
    change(&mut world, "raised", None, &set_limit(Some(6))).unwrap();
    assert!(!is_shared(&world, "raised"));
    // Whoever pauses it doesn't want it. If an agent lets it go on after that, nothing has changed.
    change(&mut world, "paused", None, &turn(false)).unwrap();
    assert!(is_shared(&world, "paused"));
    change(&mut world, "paused", work, &turn(true)).unwrap();
    assert!(is_shared(&world, "paused"));
    change(&mut world, "paused", None, &turn(false)).unwrap();
    change(&mut world, "paused", None, &turn(true)).unwrap();
    assert!(!is_shared(&world, "paused"));

    // Now that limit is used up. If the user wants one of them, it still runs.
    hear(&mut world, a, costs(4 * CREDIT));
    let refused = world.run_by_hand("wanted", "1", work).unwrap_err();
    let expected = "\"a!\" of 4 credits a day, and that's used up. Give it one of its own, or wait until \
                    tomorrow.";
    assert!(refused.ends_with(expected), "{refused}");
    world.run_by_hand("wanted", "2", None).unwrap();
    assert!(!is_shared(&world, "wanted"));
    assert_eq!(world.host.find("wanted").unwrap().under_way().count(), 1);
    change(&mut world, "users", None, &go_west).unwrap();
}

/// It has shared a limit that's used up, and the user makes it their own, however they do that. So everybody who had to
/// stop hears that it's over. But only if they give it more, its run goes on, and whoever works for that.
#[test]
fn whoever_had_to_stop_at_a_shared_limit_hears_that_it_is_over() {
    for how in ["name", "run", "limit"] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(5));
        due(&mut world, "2027-01-04T13:00");
        world.set_up("a", "b", "every day at 14:00", Some(50));
        let run = due(&mut world, "2027-01-04T14:00");
        hear(&mut world, run, costs(6 * CREDIT));
        hear(&mut world, run, ended(at_limit()));
        let change = |change: &dyn Fn(&mut AutomationDefinition)| {
            Event::Change(Box::new(world.changed("b", change)))
        };
        let event = match how {
            "name" => change(&|it| it.title.push('!')),
            "limit" => change(&set_limit(Some(40))),
            _ => Event::Run {
                id: "b".into(),
                wish: "1".into(),
                by: None,
                chain: None,
                work: None,
            },
        };
        let actions = world.host.step(world.now, event).unwrap();
        assert!(actions.contains(&Action::Lift("b".into(), run)), "{how}");
        let b = world.host.find("b").unwrap();
        let goes_on = b.goes_on_with(b.run(run).unwrap());
        assert_eq!(goes_on, how == "limit", "{how}");
    }
}

/// Another agent still works for a run when that one is over, and comes to the limit. With a higher one, it goes on, but
/// not for a run that the user has stopped.
#[test]
fn nobody_goes_on_for_a_run_that_the_user_has_stopped() {
    for (how, pauses) in [
        (End::Completed, false),
        (End::Cancelled, false),
        (End::Completed, true),
    ] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "every hour", |extra| extra.limit = Some(5));
        let run = due(&mut world, "2027-01-04T13:00");
        let helper = SessionId(Uuid::from_u128(7));
        let theirs = |world: &mut World, news| {
            let from = Some(helper);
            let heard = Event::Heard { run, from, news };
            world.host.step(world.now, heard).unwrap()
        };
        theirs(&mut world, News::Leaves(true));
        hear(&mut world, run, News::Given(None));
        hear(&mut world, run, ended(how.clone()));
        let halts = theirs(&mut world, costs(5 * CREDIT));
        assert_eq!(halts, [Action::Halt("a".into(), run)]);
        if pauses {
            world.pause("a");
        }
        world.change("a", set_limit(Some(9)));
        let it = world.one();
        assert!(it.runs[0].halted.contains(&helper));
        let goes_on = how == End::Completed && !pauses;
        assert_eq!(it.goes_on_with(&it.runs[0]), goes_on);
    }
}

/// Each one sets up the next, and the first one is long over. It still pays for all of them until nobody needs
/// that any more.
#[test]
fn nobody_gets_around_a_limit_by_setting_up_the_next_one() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "today at 13:00", |extra| extra.limit = Some(10));
    world.go_on_until(world.at("2027-01-04T13:01"));
    world.set_up("a", "b", "today at 14:00", None);
    world.go_on_until(world.at("2027-01-04T14:01"));
    assert!(!world.one().is_visible());
    world.set_up("b", "c", "today at 15:00", Some(200));
    world.set_up("b", "d", "today at 16:00", Some(200));
    world.go_on_until(world.at("2027-01-04T14:30"));
    let next = world.host.next(world.now);
    assert_eq!(next, Some(world.at("2027-01-04T15:00")), "it keeps busy");
    world.go_on_until(world.at("2027-01-04T15:01"));
    world.set_up("c", "e", "tomorrow at 9:00", Some(200));
    world.go_on_until(world.at("2027-01-04T22:00"));
    world.start();
    world.go_on_until(world.at("2027-01-04T23:00"));
    let spent = |world: &World| world.talks.values().map(Talk::cost).sum::<u64>() / CREDIT;
    assert_eq!(spent(&world), 10);
    assert_eq!(world.one().cost_today(world.now).nanos, 10 * CREDIT);
    let waits = world.host.find("d").unwrap();
    assert!(waits.runs.is_empty() && waits.is_visible() && waits.problem.is_none());
    let is_held_up = |id: &str| world.host.find(id).unwrap().is_held_up(world.now);
    assert!(
        is_held_up("d") && !is_held_up("e"),
        "tomorrow is another day"
    );
    let next = world.host.next(world.now);
    assert!(
        next.is_some_and(|next| next <= world.now),
        "it waits: {next:?}"
    );

    // The next day has a limit of its own, and that's still one for all of them.
    world.go_on_until(world.at("2027-01-05T10:00"));
    assert_eq!(spent(&world), 10 + 2 * 4);
    assert_eq!(world.one().cost_today(world.now).nanos, 2 * 4 * CREDIT);
    let left: Vec<&str> = world.host.all.iter().map(|it| &*it.id).collect();
    assert_eq!(left, ["a", "c"]);
    world.change("c", |definition| definition.enabled = true);
    world.go_on(SignedDuration::from_mins(10));
    assert_eq!(spent(&world), 10 + 2 * 4 + 2);
    assert_eq!(world.host.all, []);
}

/// The agent of a run gives some of its work to another one and doesn't wait for that. The user doesn't see
/// the automation any more, or has removed it. But the limit still counts.
#[test]
fn another_agent_can_go_on_after_the_run_but_not_after_its_limit() {
    for is_removed in [false, true] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.agent.gives = Some(SignedDuration::from_hours(3));
        world.add_with("a", "today at 13:00", |extra| extra.limit = Some(50));
        world.go_on_until(world.at("2027-01-04T13:01"));
        if is_removed {
            world.tell(Event::Remove("a".into())).unwrap();
        }
        world.go_on_until(world.at("2027-01-04T13:20"));
        // The next host knows that, too.
        world.start();
        world.check();
        let it = world.one();
        assert!(!it.is_visible() && it.under_way().count() == 0);
        let run = it.runs[0].clone();
        assert_eq!(run.cost, (4 + 20) * CREDIT);

        world.go_on_until(world.at("2027-01-04T17:00"));
        let talk = &world.talks[&run.prompt];
        let helper = talk.helper.as_ref().unwrap();
        assert_eq!(helper.ended, Some(at_limit()));
        assert_eq!(talk.cost() + helper.cost, 50 * CREDIT);
        assert_eq!(world.host.find("a"), None);
    }
}

/// The limit stops everybody who works for it, and with a higher one, all of them go on.
#[test]
fn a_higher_limit_is_for_everybody_who_works_for_the_run() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.gives = Some(SignedDuration::from_mins(30));
    world.agent.takes = SignedDuration::from_mins(10);
    world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(10));
    world.go_on_until(world.at("2027-01-04T13:20"));
    let run = world.one().runs[0].clone();
    let ends = |world: &World| {
        let talk = &world.talks[&run.prompt];
        let helper = talk.helper.as_ref().unwrap();
        (talk.ended.clone().unwrap(), helper.ended.clone().unwrap())
    };
    assert_eq!(ends(&world), (at_limit(), at_limit()));
    assert_eq!(run.cost, 10 * CREDIT);
    // Its own agent was through before that.
    world.change("a", set_limit(Some(30)));
    world.go_on(SignedDuration::from_mins(60));
    assert_eq!(ends(&world), (End::Completed, at_limit()));
    world.change("a", set_limit(None));
    world.go_on(SignedDuration::from_mins(60));
    assert_eq!(ends(&world), (End::Completed, End::Completed));
}

/// Somebody deletes the session of the other agent, or it can't be opened any more.
#[test]
fn nobody_waits_for_another_agent_that_is_gone() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    let run = due(&mut world, "2027-01-04T13:00");
    let other = SessionId(Uuid::from_u128(7));
    let theirs = |world: &mut World, news| {
        let from = Some(other);
        let heard = Event::Heard { run, from, news };
        world.host.step(world.now, heard).unwrap()
    };
    assert_eq!(theirs(&mut world, News::Leaves(true)), []);
    assert_eq!(theirs(&mut world, News::Leaves(true)), []);
    assert_eq!(world.one().runs[0].helpers, [other]);
    // It hasn't cost anything yet, but a limit is for that one as well.
    assert!(world.one().runs[0].sessions().contains(&other));
    hear(&mut world, run, News::Leaves(false));
    hear(&mut world, run, ended(End::Completed));
    world.host.step(world.now, Event::Tick).unwrap();
    let mut actions = Vec::new();
    world.one().ask(&mut actions);
    assert_eq!(actions, [Action::Ask("a".into(), run)]);
    theirs(&mut world, News::Trouble("The disk is busy.".into()));
    world.host.step(world.now, Event::Tick).unwrap();
    assert!(!world.one().is_visible());
    let gone = "Its session was deleted.".into();
    theirs(&mut world, News::Gone(gone));
    world.host.step(world.now, Event::Tick).unwrap();
    assert_eq!(world.host.find("a"), None);
}

/// After an outage, the user deletes the session with the error, and lets the reminder go on. It has a new
/// session then, and what it has cost before is still in there.
#[test]
fn a_run_that_begins_again_has_cost_something_already() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "today at 13:00", |extra| extra.limit = Some(5));
    let run = due(&mut world, "2027-01-04T13:00");
    let first = world.one().runs[0].session.clone();
    hear(&mut world, run, costs(3 * CREDIT));
    hear(&mut world, run, failed(Why::Outage));
    hear(
        &mut world,
        run,
        News::Gone("Its session was deleted.".into()),
    );
    let actions = go_on(&mut world);
    assert_eq!(actions, [Action::Start("a".into(), run)]);
    assert_ne!(world.one().runs[0].session, first);
    // Its prompt is the same, and so is the ID of its turn.
    let halt = hear(&mut world, run, costs(2 * CREDIT));
    assert_eq!(halt, [Action::Halt("a".into(), run)]);
    assert_eq!(world.one().cost_today(world.now).nanos, 5 * CREDIT);
}

/// The same, but nobody notices that the session is gone before the run should go on there.
#[test]
fn a_run_whose_session_is_gone_can_still_begin_again() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Given(None));
    hear(&mut world, run, failed(Why::Other));
    let id = || "a".to_owned();
    assert_eq!(go_on(&mut world), [Action::Resume(id(), run)]);
    let gone = "Its session was deleted.";
    hear(&mut world, run, News::Gone(gone.into()));
    world.host.step(world.now, Event::Tick).unwrap();
    assert_eq!(world.one().problem.as_deref(), Some(gone));
    assert_eq!(go_on(&mut world), [Action::Start(id(), run)]);
}

/// Somebody says "go on".
fn go_on(world: &mut World) -> Vec<Action> {
    let new = world.changed("a", |definition| definition.enabled = true);
    let changed = Event::Change(Box::new(new));
    world.host.step(world.now, changed).unwrap()
}

/// At night, somebody has to sign in again. In the morning, the user does that, and lets it go on in its
/// session or on the page, or they do something else there. Until then, it's in the list.
#[test]
fn a_single_one_that_has_failed_waits_for_a_decision() {
    for how in ["in its session", "on the page", "something else"] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add("today at 13:00");
        let run = due(&mut world, "2027-01-04T13:00");
        hear(&mut world, run, News::Given(None));
        hear(&mut world, run, failed(Why::Other));
        world.now += SignedDuration::from_hours(20);
        world.host.step(world.now, Event::Tick).unwrap();
        let it = world.one();
        assert_eq!(it.problem.as_deref(), Some("It's broken."), "{how}");
        assert!(it.is_visible() && !it.definition.enabled, "{how}");
        match how {
            "something else" => {
                hear(&mut world, run, News::TakenOver);
            }
            _ => {
                let expected = match how {
                    "on the page" => vec![Action::Resume("a".into(), run)],
                    _ => Vec::new(),
                };
                if how == "on the page" {
                    assert_eq!(go_on(&mut world), expected);
                }
                hear(&mut world, run, News::Given(None));
                assert_eq!(world.one().problem, None, "{how}");
                // It still counts.
                hear(&mut world, run, costs(CREDIT));
                assert_eq!(world.one().cost_today(world.now).nanos, CREDIT);
                hear(&mut world, run, ended(End::Completed));
            }
        }
        world.host.step(world.now, Event::Tick).unwrap();
        assert_eq!(world.host.find("a"), None, "{how}");
    }
}

/// The user writes something in the session of a run that has failed. So nobody lets that one go on any
/// more, neither after an outage nor because of a higher limit. The next one comes as always.
#[test]
fn nobody_goes_on_with_what_the_user_has_taken_over() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", |extra| extra.limit = Some(5));
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Given(None));
    hear(&mut world, run, failed(Why::Outage));
    assert!(world.one().runs[0].again.is_some());
    hear(&mut world, run, News::TakenOver);
    assert_eq!(world.one().under_way().count(), 0);

    world.now += SignedDuration::from_hours(1);
    world.host.step(world.now, Event::Tick).unwrap();
    let next = world.one().runs[0].id;
    assert_ne!(next, run);
    hear(&mut world, next, costs(5 * CREDIT));
    hear(&mut world, next, ended(at_limit()));
    hear(&mut world, next, News::TakenOver);
    let new = world.changed("a", set_limit(Some(100)));
    let changed = Event::Change(Box::new(new));
    let lift = Action::Lift("a".into(), next);
    assert_eq!(world.host.step(world.now, changed).unwrap(), [lift]);
    // The other agents that had to stop with it don't go on either, unless somebody asks them.
    assert!(!world.one().goes_on_with(&world.one().runs[0]));
    world.now += SignedDuration::from_hours(1);
    world.host.step(world.now, Event::Tick).unwrap();
    assert_ne!(world.one().runs[0].id, next);
}

/// Its prompt waits behind a turn of the user, and then the device is locked out that had set it up. Nothing
/// of it has ever run, so it stays and says why. Somebody else can let it go on, with a new prompt.
#[test]
fn a_reminder_of_a_lost_device_that_waits_in_line_stays() {
    // Its session takes the prompt away, and may even notice it first.
    for is_session_first in [false, true] {
        let laptop = GrantId(Uuid::from_u128(1));
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        let new = world.new_one("a", "today at 13:00", |extra| {
            extra.session = Some("ahp-session:/one".into());
        });
        let by = Some(laptop);
        let new = Event::Add(Box::new(New { by, ..new }));
        world.tell(new).unwrap();
        let run = due(&mut world, "2027-01-04T13:00");
        hear(&mut world, run, News::Given(Some(Waits::Turn)));
        assert!(world.one().needs(laptop));
        let prompt = world.one().runs[0].prompt;
        let is_lost = |world: &mut World| {
            world.host.step(world.now, Event::TakeBack(laptop)).unwrap();
        };
        if is_session_first {
            hear(&mut world, run, News::TakenBack);
            hear(&mut world, run, ended(End::Cancelled));
            is_lost(&mut world);
        } else {
            is_lost(&mut world);
            hear(&mut world, run, News::TakenBack);
            hear(&mut world, run, ended(End::Cancelled));
        }
        world.host.step(world.now, Event::Tick).unwrap();
        assert_eq!(world.one().problem, Some(not_any_more(true)));

        let actions = go_on(&mut world);
        assert_eq!(actions, [Action::Start("a".into(), run)]);
        let new = world.one().runs[0].prompt;
        assert_ne!(new, prompt, "that one can't come back");
    }
}

/// It has reached its limit, is over, and has left something. The next host has to tell its session that
/// nothing of it gets to the model any more.
#[test]
fn what_is_left_at_the_limit_has_to_hear_of_it_again() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every day at 13:00", |extra| extra.limit = Some(5));
    let run = due(&mut world, "2027-01-04T13:00");
    let halt = [Action::Halt("a".into(), run)];
    assert_eq!(hear(&mut world, run, costs(5 * CREDIT)), halt);
    assert_eq!(hear(&mut world, run, News::Leaves(true)), halt);
    hear(&mut world, run, ended(End::Completed));
    let (all, gone) = (world.host.all.clone(), world.host.gone.clone());
    world.host = Machine::new(all, gone);
    let asked = world
        .host
        .step(world.now, Event::Started(Vec::new()))
        .unwrap();
    assert_eq!(asked, [Action::Ask("a".into(), run)]);
    assert_eq!(hear(&mut world, run, costs(5 * CREDIT)), []);
    assert_eq!(hear(&mut world, run, News::Leaves(true)), halt);
    // On another day, there's nothing to stop.
    world.now += SignedDuration::from_hours(24);
    assert_eq!(hear(&mut world, run, News::Leaves(true)), []);
}

/// The run is over, but another agent still works for it and has used up the limit. The last host has died before
/// it could save that, and the next run is due right now. So its cost counts before anything else.
#[test]
fn nothing_starts_before_everything_is_counted() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", |extra| extra.limit = Some(5));
    let run = due(&mut world, "2027-01-04T13:00");
    let other = SessionId::new();
    let works = Event::Heard {
        run,
        from: Some(other),
        news: News::Leaves(true),
    };
    world.host.step(world.now, works).unwrap();
    hear(&mut world, run, ended(End::Completed));
    assert_eq!(world.one().under_way().count(), 0);

    let (all, gone) = (world.host.all.clone(), world.host.gone.clone());
    world.host = Machine::new(all, gone);
    world.now = world.at("2027-01-04T14:00");
    let known: Vec<_> = world.one().to_catch_up().map(|run| run.id).collect();
    assert_eq!(known, [run]);
    let cost = Cost::new(other, PromptId::new(), Price::credits(5 * CREDIT));
    let costs = Event::Started(vec![(run, cost)]);
    let actions = world.host.step(world.now, costs).unwrap();
    let expected = [Action::Halt("a".into(), run), Action::Ask("a".into(), run)];
    assert_eq!(actions, expected);
    assert_eq!(world.host.step(world.now, Event::Tick).unwrap(), []);
    let why = world.one().left_out.as_ref().map(|it| it.why);
    assert_eq!(why, Some(LeaveReason::Limit));
}

const AGENT: &str = "ahp-session:/agent";

fn said(on: Option<bool>) -> Option<AllowAll> {
    on.map(|on| AllowAll { on, by: None })
}

/// What they say about the runs of this one.
fn allow(world: &mut World, id: &str, on: Option<bool>) -> Result<(), String> {
    let (id, said, by) = (id.into(), said(on), None);
    world.tell(Event::AllowAll { id, said, by })
}

/// What counts from now on in the session of the agent that has set some of them up. `runs_of` is the automation that it
/// works for.
fn allow_there(world: &mut World, on: Option<bool>, runs_of: Option<&str>) {
    let (session, said) = (AGENT.into(), said(on));
    let runs_of = runs_of.map(str::to_owned);
    let event = Event::SaidByAgent {
        session,
        said,
        runs_of,
    };
    world.tell(event).unwrap();
}

/// An agent sets this one up where this counts.
fn add_by_agent(world: &mut World, id: &str, on: Option<bool>) {
    let new = New {
        from: Some(AGENT.into()),
        allow_all: said(on),
        ..world.new_one(id, "every hour", |_| {})
    };
    world.tell(Event::Add(Box::new(new))).unwrap();
}

/// What its next run goes by.
fn next(world: &World, id: &str) -> Option<bool> {
    let runs = world.host.find(id).unwrap().as_runs();
    runs.allow_all.next().map(|said| said.on)
}

/// An agent can make something else of it without a question, and that's no way around a no.
#[test]
fn what_was_said_about_its_runs_stays_whatever_becomes_of_it() {
    let session = |definition: &mut AutomationDefinition| {
        let mut extra = DefinitionExtra::of(definition);
        extra.session = Some("ahp-session:/one".into());
        extra.put_into(definition);
    };
    let once = |definition: &mut AutomationDefinition| shared::set_once(definition, true);
    type Change = fn(&mut AutomationDefinition);
    for (change, kind) in [
        (session as Change, Kind::Over),
        (once as Change, Kind::Single),
    ] {
        for on in [true, false] {
            let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
            world.add("every hour");
            let before = world.one().definition.clone();
            assert_eq!(world.one().as_runs().kind, Kind::Repeating);
            allow(&mut world, "a", Some(on)).unwrap();
            world.change("a", change);
            let kind_now = world.one().as_runs().kind;
            assert_eq!((kind_now, next(&world, "a")), (kind, Some(on)));
            // Where it goes on in a session of the user, that's where they say it.
            let is_done = allow(&mut world, "a", Some(!on)).is_ok();
            assert_eq!(is_done, kind == Kind::Single);
            world.change("a", |definition| *definition = before);
            assert_eq!(next(&world, "a"), Some(on != is_done));
        }
    }
}

/// Their sessions are still there, and one of them may just be asking something.
#[test]
fn what_was_said_about_its_runs_outlasts_it() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let known = |world: &World, id: &str| {
        let mut said = world.host.gone.said.iter();
        let all = said.find(|(it, _)| it == id).map(|(_, all)| *all);
        all.map(|all| (all.said.map(|said| said.on), all.at.is_some()))
    };
    let add_and_remove = |world: &mut World, id: &str, words: &[Option<bool>]| {
        world.add_with(id, "every hour", |_| {});
        for on in words {
            allow(world, id, *on).unwrap();
        }
        world.tell(Event::Remove(id.into())).unwrap();
    };
    let (yes, no) = (Some(true), Some(false));
    for (id, words, expected) in [
        ("yes", &[yes][..], Some((yes, true))),
        ("no", &[no], Some((no, true))),
        // What they've said before that in one of its sessions doesn't count again.
        ("taken back", &[yes, None], Some((None, true))),
        ("nothing", &[], None),
    ] {
        add_and_remove(&mut world, id, words);
        assert_eq!(known(&world, id), expected, "{id}");
    }
    // There's only room for the last ones, and an agent could remove a lot of them.
    for index in 0..=MOST_GONE {
        add_and_remove(&mut world, &index.to_string(), &[yes]);
    }
    assert_eq!(world.host.gone.said.len(), MOST_GONE);
    let left = ["yes", "no", "taken back"].map(|id| known(&world, id));
    assert_eq!(left, [None, Some((no, true)), None]);

    // The same if they've wanted to be asked again where its agent works.
    add_by_agent(&mut world, "theirs", yes);
    allow_there(&mut world, no, None);
    world.tell(Event::Remove("theirs".into())).unwrap();
    for index in 0..=MOST_GONE {
        add_and_remove(&mut world, &format!("more {index}"), &[yes]);
    }
    let all = world.host.gone.said.iter();
    let kept: Vec<_> = all.filter(|(_, all)| all.again.is_some()).collect();
    assert!(matches!(&kept[..], [(id, _)] if id == "theirs"), "{kept:?}");
}

/// As long as they've said nothing about its runs, the next one takes along what counts where its agent works.
#[test]
fn the_next_run_goes_by_what_counts_where_its_agent_works() {
    let mut world = World::new("2027-01-04T12:30:00+01:00[Europe/Berlin]");
    let (yes, no) = (Some(true), Some(false));
    add_by_agent(&mut world, "a", no);
    world.add_with("b", "every hour", |_| {});
    assert_eq!(next(&world, "a"), no);
    allow_there(&mut world, yes, None);
    assert_eq!([next(&world, "a"), next(&world, "b")], [yes, None]);
    for on in [no, yes] {
        allow(&mut world, "a", on).unwrap();
        allow_there(&mut world, on.map(|on| !on), None);
        assert_eq!(next(&world, "a"), on);
    }
    allow(&mut world, "a", None).unwrap();
    assert_eq!(next(&world, "a"), no);
}

/// An agent that works for a run of "a" has set up "b". What the user says about all runs of "a", or that they want to be
/// asked again where that one comes from, counts where this agent works. So somebody has to look there once more.
#[test]
fn a_word_about_all_runs_also_counts_where_their_agents_work() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let first = "ahp-session:/first";
    let from = Some(first.to_owned());
    let new = world.new_one("a", "every hour", |_| {});
    let new = Event::Add(Box::new(New { from, ..new }));
    world.tell(new).unwrap();
    add_by_agent(&mut world, "b", None);
    allow_there(&mut world, None, Some("a"));
    let mut agents = |change: &dyn Fn(&mut World)| {
        let before = world.host.clone();
        change(&mut world);
        world.host.agents_to_ask(&before)
    };
    for on in [Some(true), Some(false), None, None] {
        let found = agents(&|world| allow(world, "a", on).unwrap());
        assert_eq!(found, BTreeSet::from([AGENT.to_owned()]), "{on:?}");
    }
    let found = agents(&|world| {
        let (session, said, runs_of) = (first.into(), said(Some(false)), None);
        let event = Event::SaidByAgent {
            session,
            said,
            runs_of,
        };
        world.tell(event).unwrap();
    });
    assert_eq!(found, BTreeSet::from([AGENT.to_owned()]));
    // It's still what they've said about the sessions of these.
    let found = agents(&|world| world.tell(Event::Remove("a".into())).unwrap());
    assert_eq!(found, BTreeSet::new());
    let found = agents(&|world| allow(world, "b", Some(true)).unwrap());
    assert_eq!(found, BTreeSet::new());
}

/// The run of "a" is long over, but its agent has set up something that goes on. If the user wants to be asked again where
/// the agent works that has set up "a", that still has to get there.
#[test]
fn an_automation_stays_as_long_as_its_agents_have_set_something_up() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let first = "ahp-session:/first";
    let from = Some(first.to_owned());
    let new = world.new_one("a", "today at 13:00", |_| {});
    let new = Event::Add(Box::new(New { from, ..new }));
    world.tell(new).unwrap();
    add_by_agent(&mut world, "b", Some(true));
    allow_there(&mut world, Some(true), Some("a"));
    world.go_on(SignedDuration::from_hours(3));
    let is_visible = |world: &World| world.host.find("a").map(Automation::is_visible);
    assert_eq!(is_visible(&world), Some(false));
    let before = world.host.clone();
    let event = Event::SaidByAgent {
        session: first.into(),
        said: said(Some(false)),
        runs_of: None,
    };
    world.tell(event).unwrap();
    let agents = world.host.agents_to_ask(&before);
    assert_eq!(agents, BTreeSet::from([AGENT.to_owned()]));

    // Nobody sees it any more, so there's room for as many as ever.
    for index in 1..MOST {
        world.add_with(&format!("more {index}"), "every day at 3:00", |_| {});
    }
    let new = world.new_one("one too many", "every hour", |_| {});
    let refused = world.tell(Event::Add(Box::new(new))).unwrap_err();
    assert!(refused.contains("Remove some first"), "{refused}");

    world.tell(Event::Remove("b".into())).unwrap();
    world.go_on(SignedDuration::from_hours(1));
    assert_eq!(is_visible(&world), None);
}

/// What a device has allowed goes with it. What it has said no to, nobody has said yes to.
#[test]
fn a_lost_device_has_allowed_nothing() {
    let (laptop, other) = (GrantId(Uuid::from_u128(1)), GrantId(Uuid::from_u128(2)));
    for (on, left) in [(true, None), (false, Some(false))] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add("every hour");
        add_by_agent(&mut world, "b", None);
        let by = Some(laptop);
        let (id, said) = ("a".into(), Some(AllowAll { on, by }));
        world.tell(Event::AllowAll { id, said, by }).unwrap();
        let (session, runs_of) = (AGENT.into(), None);
        let event = Event::SaidByAgent {
            session,
            said,
            runs_of,
        };
        world.tell(event).unwrap();
        for (grant, expected) in [(other, Some(on)), (laptop, left)] {
            world.lose_device(grant);
            for id in ["a", "b"] {
                assert_eq!(next(&world, id), expected);
                let is_on = world.host.find(id).unwrap().definition.enabled;
                assert!(is_on, "it goes on, and only asks again");
            }
        }
    }
}

/// What it was for has begun, so what counts for that is in its session. A run that somebody has wanted before that is
/// another one.
#[test]
fn only_the_one_that_it_was_for_is_its_only_run() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.prints = Ok("Nothing new.".into());
    world.agent.takes = SignedDuration::from_mins(5);
    world.add("today at 13:00");
    world.run_by_hand("a", "now", None).unwrap();
    world.go_on(SignedDuration::from_mins(1));
    assert!(world.one().is_under_way());
    assert_eq!(world.one().only_session(), None);
    world.go_on(SignedDuration::from_mins(60));
    let run = &world.one().runs[0];
    assert!(run.has_session() && world.one().runs.len() == 2);
    assert_eq!(world.one().only_session(), Some(&*run.session));

    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.agent.takes = SignedDuration::from_mins(5);
    world.add("every hour");
    world.go_on(SignedDuration::from_mins(61));
    assert!(world.one().is_under_way() && world.one().only_session().is_none());
}

/// Every client that opens the session makes it say once more that there's no connection.
#[test]
fn an_outage_that_is_told_again_does_not_last_longer() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every day at 13:00");
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Given(None));
    hear(&mut world, run, failed(Why::Outage));
    let again = world.one().runs[0].again;
    for _ in 0..3 {
        world.now += SignedDuration::from_mins(3);
        hear(&mut world, run, failed(Why::Outage));
        assert_eq!(world.one().runs[0].again, again);
    }
}

/// The user comes back after a weekend, and the list still says what they haven't read.
#[test]
fn the_last_result_stays_however_often_there_was_nothing() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.go_on(SignedDuration::from_mins(130));
    let last = world.one().runs[0].id;
    world.agent.is_quiet = true;
    world.go_on(SignedDuration::from_hours(48));
    assert_eq!(world.one().runs.len(), MOST_RUNS);
    let news: Vec<_> = world
        .one()
        .runs
        .iter()
        .filter(|run| run.has_news())
        .collect();
    assert_eq!((news.len(), news[0].id), (1, last));
}

/// However many come after it.
#[test]
fn a_run_stays_as_long_as_it_can_go_on() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("every hour");
    world.agent.leaves = Some(SignedDuration::from_hours(30));
    world.go_on(SignedDuration::from_mins(70));
    world.agent.leaves = None;
    let first = world.one().runs[0].id;
    world.go_on(SignedDuration::from_hours(24));
    assert_eq!(world.one().runs.len(), MOST_RUNS);
    assert!(world.one().run(first).is_some_and(|run| run.leaves));
    world.go_on(SignedDuration::from_hours(24));
    assert!(world.one().run(first).is_none());
}

/// Nothing else would say it: the prompt has never got to the agent, or the agent couldn't go on.
#[test]
fn a_single_one_that_has_lost_its_session_says_so() {
    let gone = || News::Gone("Its session was deleted.".into());
    let refused = || News::Refused("Its session is damaged.".into());
    let given = News::Given;
    for (name, before, lost, is_told) in [
        (
            "it waits for the agent",
            vec![given(Some(Waits::Turn))],
            gone(),
            true,
        ),
        ("it was never given", vec![News::Busy], gone(), true),
        (
            "an outage",
            vec![given(None), failed(Why::Outage)],
            gone(),
            true,
        ),
        ("it can't be opened", vec![given(None)], refused(), false),
    ] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        world.add_with("a", "today at 13:00", |extra| {
            extra.session = Some("ahp-session:/one".into());
        });
        let run = due(&mut world, "2027-01-04T13:00");
        for news in before {
            hear(&mut world, run, news);
        }
        let says_why = hear(&mut world, run, lost);
        if is_told {
            // The user may not know that it was still waiting there. So a new session says that.
            assert_eq!(says_why, [Action::Start("a".into(), run)], "{name}");
            assert!(world.one().runs[0].is_own, "{name}");
            let message = world.one().runs[0].missing.clone().unwrap();
            let why = Why::Other;
            hear(&mut world, run, ended(End::Failed { why, message }));
        }
        world.host.step(world.now, Event::Tick).unwrap();
        let it = world.host.find("a").unwrap_or_else(|| panic!("{name}"));
        let problem = it.problem.clone().unwrap_or_default();
        assert!(problem.contains(" session "), "{name}: {problem}");

        // The user lets it go on in another place.
        world.now += SignedDuration::from_mins(10);
        world.change("a", |definition| {
            let extra = DefinitionExtra {
                session: None,
                ..DefinitionExtra::of(definition)
            };
            extra.put_into(definition);
            definition.enabled = true;
        });
        let runs = &world.one().runs;
        let talk = &world.talks[&runs[0].prompt];
        assert!(runs.len() == 1 && talk.session.is_none(), "{name}");
        assert!(world.one().lost.is_none(), "{name}");
    }

    // Whoever deletes a session while the agent works there knows that this was it.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add("today at 13:00");
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Given(None));
    hear(&mut world, run, gone());
    world.host.step(world.now, Event::Tick).unwrap();
    assert_eq!(world.host.find("a"), None);
}

/// A program for backups has the file of the session open for a moment, today and tomorrow. In between,
/// everything is fine: the prompt waits there, or can't be given yet.
#[test]
fn two_short_troubles_are_not_a_long_one() {
    let trouble = || News::Trouble("Somebody else has the file.".into());
    for between in [News::Given(Some(Waits::Turn)), News::Busy] {
        let mut world = World::new("2027-01-08T12:00:00+01:00[Europe/Berlin]");
        world.add("today at 13:00");
        let run = due(&mut world, "2027-01-08T13:00");
        for _ in 0..2 {
            hear(&mut world, run, trouble());
            world.now += SignedDuration::from_mins(2);
            hear(&mut world, run, between.clone());
            world.now += SignedDuration::from_hours(25);
        }
        hear(&mut world, run, trouble());
        assert_eq!(world.one().under_way().count(), 1);
        assert_eq!(world.one().runs[0].waits, Some(Waits::Trouble));
        world.now += SignedDuration::from_hours(25);
        hear(&mut world, run, trouble());
        assert_eq!(world.one().under_way().count(), 0);
    }
    // An outage is something else. It isn't over only because the session can be read.
    let mut world = World::new("2027-01-08T12:00:00+01:00[Europe/Berlin]");
    world.add("every day at 13:00");
    let run = due(&mut world, "2027-01-08T13:00");
    let hours = (0..100).find(|_| {
        hear(&mut world, run, News::Given(None));
        hear(&mut world, run, failed(Why::Outage));
        world.now += SignedDuration::from_hours(1);
        world.one().under_way().count() == 0
    });
    assert_eq!(hours, Some(24));
}

/// The user clicks on "Resume" in its session, again and again.
#[test]
fn one_run_is_one_failure_however_often_it_is_taken_up() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    let broken = End::Failed {
        why: Why::Other,
        message: "No, thanks.".into(),
    };
    world.agent.how = broken.clone();
    world.add("every day at 13:00");
    world.go_on(SignedDuration::from_mins(70));
    let run = world.one().runs[0].clone();
    for _ in 0..5 {
        world.take_up(&run);
        world.go_on(SignedDuration::from_mins(10));
    }
    assert_eq!((world.one().failures, world.one().runs.len()), (1, 1));
    assert!(world.one().definition.enabled);
    // If it works in the end, that counts.
    world.agent.how = End::Completed;
    world.take_up(&run);
    world.go_on(SignedDuration::from_mins(10));
    assert_eq!(world.one().failures, 0);

    // Its command doesn't work. The agent finds out why, and goes on with that later.
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every day at 13:00", |extra| {
        extra.look = Some("list".into())
    });
    world.prints = Err("There's no such program.".into());
    world.agent.leaves = Some(SignedDuration::from_hours(1));
    world.go_on_until(world.at("2027-01-04T14:00"));
    world.agent.leaves = None;
    assert_eq!(world.one().failures, 1);
    world.go_on_until(world.at("2027-01-05T12:00"));
    assert_eq!((world.one().failures, world.talks.len()), (1, 1));
    assert!(world.talks.values().all(|talk| talk.is_woken));
}

/// The laptop has set it up, and maybe the user has changed its name since then. It waits for the network, or its
/// agent is at work, and that one is stopped in its session.
#[test]
fn a_run_that_ends_with_a_lost_device_says_so() {
    let laptop = GrantId(Uuid::from_u128(7));
    for (is_changed, waits) in [(false, true), (true, true), (true, false)] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        let by = Some(laptop);
        let new = world.new_one("a", "today at 13:00", |_| {});
        let new = Event::Add(Box::new(New { by, ..new }));
        world.host.step(world.now, new).unwrap();
        let run = due(&mut world, "2027-01-04T13:00");
        hear(&mut world, run, News::Given(None));
        if waits {
            hear(&mut world, run, failed(Why::Outage));
        }
        if is_changed {
            let new = world.changed("a", |definition| definition.title = "Another name".into());
            let change = Event::Change(Box::new(new));
            world.host.step(world.now, change).unwrap();
        }
        assert!(world.one().needs(laptop));
        world.host.step(world.now, Event::TakeBack(laptop)).unwrap();
        // As long as somebody is at work, only the session knows whether that's still for this device.
        assert_eq!(world.one().is_busy(), !waits);
        if !waits {
            hear(&mut world, run, News::TakenBack);
        }
        world.host.step(world.now, Event::Tick).unwrap();
        assert_eq!(world.one().problem, Some(not_any_more(!is_changed)));
        assert!(!world.one().is_busy());
        // That's no failure.
        let ended = world.one().runs[0].ended.as_ref();
        assert_eq!(ended.map(|it| &it.how), Some(&End::Cancelled));

        // Somebody else lets it go on. What was stopped there can't come back.
        let actions = go_on(&mut world);
        let expected = match waits {
            true => Action::Resume("a".into(), run),
            false => Action::Start("a".into(), run),
        };
        assert_eq!(actions, [expected]);
    }
}

/// It has failed, and somebody else lets it go on in its session. So from then on, it's theirs, whoever has set it
/// up. If they may not do that any more, it still says so.
#[test]
fn whoever_takes_a_run_up_answers_for_it() {
    let laptop = GrantId(Uuid::from_u128(7));
    for (by, resumed_by) in [(Some(laptop), None), (None, Some(laptop))] {
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        let new = world.new_one("a", "today at 13:00", |extra| extra.limit = Some(2));
        let new = Event::Add(Box::new(New { by, ..new }));
        world.host.step(world.now, new).unwrap();
        let run = due(&mut world, "2027-01-04T13:00");
        hear(&mut world, run, News::By(by));
        hear(&mut world, run, News::Given(None));
        hear(&mut world, run, failed(Why::Other));
        hear(&mut world, run, News::By(resumed_by));
        hear(&mut world, run, News::Given(None));
        world.host.step(world.now, Event::TakeBack(laptop)).unwrap();
        assert_eq!(world.one().under_way().count(), 1);
        if resumed_by.is_some() {
            hear(&mut world, run, News::TakenBack);
            world.host.step(world.now, Event::Tick).unwrap();
            assert_eq!(world.one().problem, Some(not_any_more(false)));
        } else {
            // The limit still counts.
            let halt = [Action::Halt("a".into(), run)];
            assert_eq!(hear(&mut world, run, costs(2 * CREDIT)), halt);
            hear(&mut world, run, ended(End::Completed));
            world.host.step(world.now, Event::Tick).unwrap();
            assert_eq!(world.host.find("a"), None);
        }
    }
}

/// Others have worked for it, and had to stop at its limit. One of them hasn't cost anything, and the host dies before
/// it can say that they may go on.
#[test]
fn a_higher_limit_gets_to_everybody_who_had_to_stop() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", |extra| extra.limit = Some(5));
    let run = due(&mut world, "2027-01-04T13:00");
    let others = [7, 8].map(|number| SessionId(Uuid::from_u128(number)));
    let theirs = |world: &mut World, from, news| {
        let from = Some(from);
        let heard = Event::Heard { run, from, news };
        world.host.step(world.now, heard).unwrap()
    };
    theirs(&mut world, others[0], News::Leaves(true));
    theirs(&mut world, others[1], costs(5 * CREDIT));
    theirs(&mut world, others[0], News::Leaves(false));
    hear(&mut world, run, ended(at_limit()));
    let home = world.one().runs[0].home();
    let mut had_to_stop = world.one().runs[0].halted.clone();
    had_to_stop.sort();
    let mut all = vec![others[0], others[1], home];
    all.sort();
    assert_eq!(had_to_stop, all);

    let more = Event::Change(Box::new(world.changed("a", set_limit(Some(9)))));
    let lift = Action::Lift("a".into(), run);
    let actions = world.host.step(world.now, more).unwrap();
    assert!(actions.contains(&lift));
    let (all, gone) = (world.host.all.clone(), world.host.gone.clone());
    let saved = serde_json::to_string(&Saved { all, gone }).unwrap();
    let saved: Saved = serde_json::from_str(&saved).unwrap();
    world.host = Machine::new(saved.all, saved.gone);
    let actions = world
        .host
        .step(world.now, Event::Started(Vec::new()))
        .unwrap();
    assert!(actions.contains(&lift), "{actions:?}");
    assert_eq!(world.one().runs[0].halted.len(), 3);
    // Now it has said so.
    world.host.step(world.now, Event::Tick).unwrap();
    assert_eq!(world.one().runs[0].halted, []);
    let actions = world
        .host
        .step(world.now, Event::Started(Vec::new()))
        .unwrap();
    assert!(!actions.contains(&lift));
}

/// For a day, nothing could be saved. Then the session can take the prompt after all.
#[test]
fn a_prompt_that_was_saved_very_late_is_still_a_run() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "today at 13:00", |extra| extra.limit = Some(2));
    let run = due(&mut world, "2027-01-04T13:00");
    let session = world.one().runs[0].session.clone();
    for _ in 0..2 {
        hear(&mut world, run, News::Trouble("The disk is full.".into()));
        world.now += SignedDuration::from_hours(25);
    }
    let run_now = |world: &World| world.one().runs[0].clone();
    assert!(run_now(&world).ended.is_some() && run_now(&world).started.is_none());

    // The user lets it go on. It may be there already, so it has to be the same session.
    let before = world.host.clone();
    let new = world.changed("a", |definition| definition.enabled = true);
    let goes_on = world.host.step(world.now, Event::Change(Box::new(new)));
    assert_eq!(goes_on.unwrap(), [Action::Start("a".into(), run)]);
    assert_eq!(run_now(&world).session, session);

    // Or nobody does anything, and it begins by itself.
    world.host = before;
    hear(&mut world, run, News::Given(None));
    assert!(run_now(&world).ended.is_none());
    let halt = hear(&mut world, run, costs(2 * CREDIT));
    assert_eq!(halt, [Action::Halt("a".into(), run)]);
}

/// The prompt can't be given to that session, because another run there waits for the network.
#[test]
fn a_run_that_waits_moves_with_its_automation() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "today at 13:00", |extra| {
        extra.session = Some("ahp-session:/one".into());
    });
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Busy);
    world.now += SignedDuration::from_mins(5);
    world.change("a", |definition| {
        let extra = DefinitionExtra {
            session: None,
            ..DefinitionExtra::of(definition)
        };
        extra.put_into(definition);
    });
    world.tick();
    let run = &world.one().runs[0];
    assert!(run.is_own && run.started.is_some());
    assert!(world.talks.values().all(|talk| talk.session.is_none()));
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

/// What repeats in a session of the user goes on somewhere else now, but its last run still waits for the network
/// there. Then they delete that session.
#[test]
fn a_session_from_before_stops_nothing() {
    let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
    world.add_with("a", "every hour", in_session);
    let run = due(&mut world, "2027-01-04T13:00");
    hear(&mut world, run, News::Given(None));
    hear(&mut world, run, failed(Why::Outage));
    world.change("a", |definition| {
        let extra = DefinitionExtra {
            session: None,
            ..DefinitionExtra::of(definition)
        };
        extra.put_into(definition);
    });
    hear(&mut world, run, News::Gone(DELETED.into()));
    let it = world.one();
    let expected = (true, None, None);
    let is = (it.definition.enabled, it.problem.clone(), it.lost.clone());
    assert_eq!(is, expected);
    assert!(it.runs[0].ended.is_some() && it.failures == 0, "{it:?}");
    world.go_on(SignedDuration::from_mins(70));
    assert!(world.one().runs[0].is_own);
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
        let to_own_session = |extra: &mut DefinitionExtra| {
            (extra.session, extra.limit) = (Some("ahp-session:/one".into()), Some(20));
        };
        world.add_with("c", "in 5 hours", to_own_session);
        let laptop = GrantId(Uuid::from_u128(7));
        let theirs = world.new_one("d", "in 2 hours", |_| {});
        let by = Some(laptop);
        world
            .tell(Event::Add(Box::new(New { by, ..theirs })))
            .unwrap();
        let (mut changes, mut known) = (0, HashMap::new());
        for step in 0..60 {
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
            let failed = |why, message: &str| End::Failed {
                why,
                message: message.into(),
            };
            world.agent.how = match dice.roll(6) {
                0 | 1 => failed(Why::Outage, "There's no connection."),
                2 => failed(Why::Other, "It's broken."),
                _ => End::Completed,
            };
            world.refuses = (dice.roll(6) == 0).then(|| "There's no such folder.".into());
            let hours = SignedDuration::from_hours(dice.roll(5) as i64);
            world.agent.leaves = (dice.roll(3) == 0).then_some(hours);
            let minutes = SignedDuration::from_mins(dice.roll(90) as i64);
            world.agent.gives = (dice.roll(3) == 0).then_some(minutes);
            world.is_busy = dice.roll(3) == 0;
            world.asks_at_once = dice.roll(3) == 0;
            let id = ["a", "b", "c", "d"][dice.roll(4) as usize];
            if dice.roll(3) == 0 {
                world.go_deaf();
            }
            let is_there = world
                .host
                .find(id)
                .is_some_and(|it| !it.is_over && !it.is_removed);
            let now = world.now.to_zoned(world.zone.clone());
            match dice.roll(15) {
                0 if is_there => {
                    let limit = Some(5 + dice.roll(40) as u32);
                    world.change(id, set_limit(limit));
                }
                // It may be at its limit, or its time may be over.
                1 if is_there => {
                    let _ = world.try_change(id, |definition| definition.enabled = true);
                }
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
                6 => world.take_up_one(id),
                7 => world.begin_in_1970(SignedDuration::from_mins(dice.roll(30) as i64)),
                8 if dice.roll(4) == 0 => world.lose_device(laptop),
                9 if dice.roll(4) == 0 => world.delete(),
                10 => world.ask(),
                11 => world.take_over_one(id),
                12 if is_there => {
                    let (is_theirs, goes_on) = (dice.roll(2) == 0, dice.roll(2) == 0);
                    let place = |definition: &mut AutomationDefinition| {
                        let extra = DefinitionExtra {
                            session: is_theirs.then(|| "ahp-session:/one".into()),
                            ..DefinitionExtra::of(definition)
                        };
                        extra.put_into(definition);
                        definition.enabled |= goes_on;
                    };
                    let _ = world.try_change(id, place);
                }
                13 if is_there => {
                    let wish = format!("wish {step}");
                    let _ = world.run_by_hand(id, &wish, None);
                }
                _ => world.go_on(SignedDuration::from_mins(dice.roll(60) as i64)),
            }
            world.listen();
            world.check();
            for id in ["a", "b", "c", "d"] {
                let about = format!("seed {seed}, {id}, {}", world.now);
                let mut talks = world.talks.values().filter(|talk| talk.automation == id);
                // After a failure, it waits until the user has decided about that. What wakes an agent once
                // more is only there if it was through before.
                let has_run = talks.any(|talk| {
                    let is_good = matches!(talk.ended, Some(End::Completed | End::Cancelled));
                    let is_it = !talk.is_repair && !talk.is_queued;
                    is_it && (is_good || talk.is_woken || talk.is_taken_over)
                });
                match world.host.find(id).filter(|it| it.is_visible()) {
                    None => assert!(has_run, "{about}: it's gone, and it has never run"),
                    Some(it) => {
                        let is_waiting = it.definition.enabled && it.due.is_some();
                        let goes_on = is_waiting || it.is_busy() || it.is_over;
                        assert!(goes_on || it.problem.is_some(), "{about}: {it:?}");
                        // When it stops, there's a session that says so, and somebody hears of it. If its command
                        // is broken, that's one whose agent has found out why. Only whoever takes a device's
                        // rights away knows what they do.
                        let has_stopped =
                            known.insert(id, it.problem.clone()).flatten() != it.problem;
                        let is_theirs = [true, false].map(|own| Some(not_any_more(own)));
                        let is_told = is_theirs.contains(&it.problem)
                            || it.runs.iter().any(|run| {
                                let talk = world.talks.get(&run.prompt);
                                let talk = talk.filter(|it| it.ended.is_some());
                                talk.is_some_and(|it| run.has_failed() || it.is_repair)
                            });
                        let is_fine = goes_on || !has_stopped || is_told;
                        assert!(is_fine, "{about}: nobody hears of it: {it:?}");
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
            let hours = SignedDuration::from_hours(dice.roll(5) as i64);
            world.agent.leaves = (dice.roll(4) == 0).then_some(hours);
            let minutes = SignedDuration::from_mins(dice.roll(90) as i64);
            world.agent.gives = (dice.roll(4) == 0).then_some(minutes);
            world.asks_at_once = dice.roll(3) == 0;
            let id = ["a", "b", "c"][dice.roll(3) as usize];
            if dice.roll(3) == 0 {
                world.go_deaf();
            }
            match dice.roll(13) {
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
                6 => world.take_up_one(id),
                // If it was just set back as well, things may come again, too.
                7 if world.host.all.iter().all(|it| it.settled <= world.now) => {
                    world.begin_in_1970(SignedDuration::from_mins(dice.roll(30) as i64));
                }
                _ => world.go_on(SignedDuration::from_mins(dice.roll(200) as i64)),
            }
            world.listen();
            for it in &world.host.all {
                let about = format!("seed {seed}, {}, {}", it.id, world.now);
                let mut times: Vec<Timestamp> = it
                    .runs
                    .iter()
                    .filter_map(|run| match run.cause {
                        // In 1970, the same times come each time.
                        Cause::Time { at, .. } => Some(at).filter(|at| at.as_second() > 1 << 30),
                        Cause::Hand(_) => None,
                    })
                    .collect();
                let count = times.len();
                times.sort();
                times.dedup();
                assert_eq!(times.len(), count, "{about}: the same time twice");
                let most = u64::from(limit) * CREDIT;
                for (day, cost) in &it.costs {
                    // The last reply of each run may be a bit too much.
                    let over = cost.saturating_sub(most);
                    let talks = || world.talks.values().filter(|talk| talk.automation == it.id);
                    let left = talks().filter(|talk| talk.is_woken).count() as u64;
                    let runs = 1 + world.taken_up.len() as u64 + world.other_days + left;
                    let helpers = talks().filter(|talk| talk.helper.is_some()).count() as u64;
                    let is_fine = over <= (runs * 32 + helpers * 92) * CREDIT;
                    assert!(is_fine, "{about}: {day} has cost {cost}");
                }
            }
        }
        // In peace, everything goes on.
        world.dies = None;
        (world.agent.leaves, world.agent.gives) = (None, None);
        world.agent.takes = SignedDuration::from_mins(2);
        world.agent.cost = 0;
        let latest = world.host.all.iter().map(|it| it.settled).max().unwrap();
        world.go_on_until(latest.max(world.now) + SignedDuration::from_hours(30));
        for minute in 0.. {
            let mut all = world.host.all.iter();
            let Some(it) = all.find(|it| it.under_way().next().is_some()) else {
                break;
            };
            assert!(minute < 10_000, "seed {seed} never ends: {it:#?}");
            world.go_on(SignedDuration::from_mins(1));
        }
        for it in &world.host.all {
            let (plan, about) = (it.plan.as_ref().unwrap(), format!("seed {seed}, {}", it.id));
            assert_eq!(plan.last(it.settled, world.now), None, "{about}");
            assert_eq!((&it.look, it.definition.enabled), (&None, true), "{about}");
            // Whatever it was, it counts, and only once.
            let talks = world.talks.values().filter(|talk| talk.automation == it.id);
            let helper = |talk: &Talk| talk.helper.as_ref().map_or(0, |helper| helper.cost);
            let all: u64 = talks.map(|talk| talk.cost() + helper(talk)).sum();
            assert_eq!(it.costs.values().sum::<u64>(), all, "{about}");
        }
        let given: usize = world.host.all.iter().map(|it| it.admitted as usize).sum();
        assert_eq!(given, world.talks.len(), "seed {seed}");
    }
}

/// Where every automation comes from, and what each has cost by then. That's what the machine should know, too.
#[derive(Default)]
struct Families {
    /// The first automation that this one comes from. That can be itself.
    first: BTreeMap<String, String>,
    /// What it had cost when it came to that one.
    before: BTreeMap<String, u64>,
    /// What others have cost that don't belong to this one any more.
    others: BTreeMap<String, u64>,
}

impl Families {
    fn cost(world: &World, id: &str) -> u64 {
        let talks = world.talks.values().filter(|talk| talk.automation == id);
        let helper = |talk: &Talk| talk.helper.as_ref().map_or(0, |helper| helper.cost);
        talks.map(|talk| talk.cost() + helper(talk)).sum()
    }

    /// From now on, what this one costs is for that one.
    fn give(&mut self, world: &World, id: &str, to: &str) {
        let cost = Self::cost(world, id);
        let before = self.before.insert(id.into(), cost).unwrap_or(0);
        let last = self.first.insert(id.into(), to.into());
        if let Some(last) = last.filter(|last| last != id) {
            *self.others.entry(last).or_default() += cost - before;
        }
    }

    fn of(&self, first: &str) -> Vec<&str> {
        let all = self.first.iter().filter(|(_, it)| *it == first);
        all.map(|(id, _)| id.as_str()).collect()
    }

    fn check(&self, world: &World, about: &str) {
        for it in &world.host.all {
            let about = format!("{about}, {}, {}", it.id, world.now);
            let first = &self.first[&it.id];
            assert!(world.host.find(first).is_some(), "{about}: nobody pays");
            let is_known = |id: &&str| world.host.find(id).is_some();
            let pays = self.of(&it.id).into_iter().filter(is_known).count() > 1;
            let is_needed = it.is_visible() || pays || !it.is_done();
            assert!(is_needed, "{about}: nobody needs it any more");

            let theirs = self.of(&it.id).into_iter().filter(|id| *id != it.id);
            let theirs = theirs.map(|id| Self::cost(world, id) - self.before[id]);
            let others = self.others.get(&it.id).copied().unwrap_or(0);
            let all = Self::cost(world, &it.id) + theirs.sum::<u64>() + others;
            assert_eq!(
                it.costs.values().sum::<u64>(),
                all,
                "{about}: what it costs"
            );

            let limit = it.plan.as_ref().and_then(|plan| plan.limit);
            if limit.is_none_or(|limit| it.cost_today(world.now).nanos < limit) {
                continue;
            }
            for id in self.of(&it.id).into_iter().chain([it.id.as_str()]) {
                let mut talks = world.talks.values().filter(|talk| talk.automation == id);
                let is_at_work =
                    |talk: &Talk| talk.ended.is_none() && !talk.is_queued || talk.helps().is_some();
                assert!(!talks.any(is_at_work), "{about}: {id} works at the limit");
            }
        }
    }
}

/// Agents set up one after the other, the user changes this and that, and the host dies. Nothing that comes of an
/// automation works on once that one has reached its limit, and everything counts once.
#[test]
fn whatever_comes_of_an_automation_has_one_limit() {
    let mut reached = 0;
    for seed in 1..=80_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut world = World::new("2027-03-26T12:00:00+01:00[Europe/Berlin]");
        let mut families = Families::default();
        for (id, when) in [("a", "every 2 hours"), ("b", "in 1 hour")] {
            world.add_with(id, when, |extra| extra.limit = Some(30));
            families.give(&world, id, id);
        }
        for step in 0..80 {
            world.agent.takes = SignedDuration::from_mins(dice.roll(20) as i64);
            let hours = SignedDuration::from_hours(dice.roll(5) as i64);
            world.agent.leaves = (dice.roll(4) == 0).then_some(hours);
            let minutes = SignedDuration::from_mins(dice.roll(40) as i64);
            world.agent.gives = (dice.roll(4) == 0).then_some(minutes);
            let at_work = world.talks.values();
            let at_work = at_work.filter(|talk| talk.ended.is_none() && !talk.is_queued);
            let mut at_work: Vec<String> = at_work.map(|talk| talk.automation.clone()).collect();
            at_work.sort();
            let may_change = |it: &&Automation| !it.is_over && !it.is_removed;
            let there = world.host.all.iter().filter(may_change);
            let there: Vec<String> = there.map(|it| it.id.clone()).collect();
            let mut one_of = |all: &[String]| {
                let count = all.len() as u64;
                (count > 0).then(|| all[dice.roll(count) as usize].clone())
            };
            let (agent, id) = (one_of(&at_work), one_of(&there));
            match (dice.roll(12), agent, id) {
                (0..=3, Some(agent), _) => {
                    let id = format!("{seed}-{step}");
                    let when = ["in 5 minutes", "in 1 hour", "tomorrow at 9:00"];
                    let limit = [None, Some(5), Some(100)][dice.roll(3) as usize];
                    world.set_up(&agent, &id, when[dice.roll(3) as usize], limit);
                    let first = families.first[&agent].clone();
                    families.give(&world, &id, &first);
                }
                // It changes another one, or starts it. That's still whose it was before.
                (4, Some(agent), Some(id)) => {
                    let work = Some(world.host.find(&agent).unwrap().runs[0].prompt);
                    let before = DefinitionExtra::of(&world.host.find(&id).unwrap().definition);
                    let limit = 5 + dice.roll(40) as u32;
                    let new = New {
                        work,
                        ..world.changed(&id, set_limit(Some(limit)))
                    };
                    let done = world.tell(Event::Change(Box::new(new)));
                    let is_higher = before.limit.is_some_and(|before| limit > before);
                    assert_eq!(done.is_err(), is_higher, "seed {seed}, step {step}");
                    let _ = world.run_by_hand(&id, &step.to_string(), work);
                }
                (9, _, Some(id)) => {
                    if world.run_by_hand(&id, &step.to_string(), None).is_ok() {
                        families.give(&world, &id, &id);
                    }
                }
                // From now on, it belongs to the user.
                (5, _, Some(id)) => {
                    let before = DefinitionExtra::of(&world.host.find(&id).unwrap().definition);
                    let limit = 5 + dice.roll(40) as u32;
                    // The same one again says nothing, at least if it's paused.
                    let limit = limit + u32::from(before.limit == Some(limit));
                    world.change(&id, set_limit(Some(limit)));
                    families.give(&world, &id, &id);
                }
                (6, _, Some(id)) => {
                    let goes_on = world.try_change(&id, |definition| definition.enabled = true);
                    if goes_on.is_ok() {
                        families.give(&world, &id, &id);
                    }
                }
                (7, _, Some(id)) if dice.roll(3) == 0 => {
                    world.tell(Event::Remove(id)).unwrap();
                }
                (8, ..) => world.start(),
                _ => {
                    world.dies = match dice.roll(6) {
                        0 => Some(Death::BeforeSaving),
                        1 => Some(Death::AfterSaving),
                        2 => Some(Death::AfterDoing),
                        _ => None,
                    };
                    world.go_on(SignedDuration::from_mins(dice.roll(100) as i64));
                    world.dies = None;
                }
            }
            // First goes what's over, and then what has paid for that.
            (0..2).for_each(|_| world.tick());
            families.check(&world, &format!("seed {seed}, step {step}"));
            let is_full = |it: &&Automation| it.payer.is_some() && it.is_at_limit(world.now);
            reached += world.host.all.iter().filter(is_full).count();
        }
    }
    assert!(reached > 500, "it hardly ever came to that: {reached}");
}

/// What the user has said last about an automation.
#[derive(Clone, Copy, Debug, Default)]
struct Will {
    is_removed: bool,
    is_paused: bool,
    /// Nobody else has wanted it since the laptop has set it up.
    is_laptops: bool,
}

/// The user pauses, removes and tries automations, archives the session where some of them go on, and loses the laptop.
/// Agents fail, and the host dies. Only what the user still wants starts by itself. And once everything is fine again,
/// one good run is enough for all of that.
#[test]
fn only_what_the_user_wants_starts_by_itself() {
    let laptop = GrantId(Uuid::from_u128(7));
    // The laptop has set up the last two, and each second one goes on in the session of the user.
    const ALL: [&str; 4] = ["own", "there", "laptop's", "laptop's there"];
    let (mut unwanted, mut again) = (0, 0);
    for seed in 1..=300_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut world = World::new("2027-01-04T12:00:00+01:00[Europe/Berlin]");
        let mut wills = [Will::default(); 4];
        for (index, id) in ALL.into_iter().enumerate() {
            let mut new = world.new_one(id, "every hour", |extra| {
                extra.limit = None;
                if index % 2 == 1 {
                    in_session(extra);
                }
            });
            wills[index].is_laptops = index >= 2;
            new.by = (index >= 2).then_some(laptop);
            world.tell(Event::Add(Box::new(new))).unwrap();
        }
        for step in 0..30 {
            let index = dice.roll(4) as usize;
            let (id, is_in_session) = (ALL[index], index % 2 == 1);
            let is_there = |it: &Automation| !it.is_removed && !it.is_over;
            let is_there = world.host.find(id).is_some_and(is_there);
            let will = &mut wills[index];
            match dice.roll(12) {
                0 if is_there => {
                    world.pause(id);
                    (will.is_paused, will.is_laptops) = (true, false);
                }
                1 if is_there && !(world.is_archived && is_in_session) => {
                    world.change(id, |definition| definition.enabled = true);
                    (will.is_paused, will.is_laptops) = (false, false);
                }
                2 if is_there && dice.roll(3) == 0 => {
                    world.tell(Event::Remove(id.into())).unwrap();
                    will.is_removed = true;
                }
                // It may be at work.
                3 | 4 if is_there => _ = world.run_by_hand(id, &step.to_string(), None),
                5 => world.archive(!world.is_archived),
                6 if world.lost.is_none() && dice.roll(3) == 0 => world.lose_device(laptop),
                7 | 8 => {
                    let is_good = dice.roll(2) == 0;
                    world.agent.how = match is_good {
                        true => End::Completed,
                        false => failure(Why::Other),
                    };
                    let time = SignedDuration::from_hours(9);
                    world.agent.leaves = (dice.roll(3) == 0).then_some(time);
                }
                _ => {
                    let deaths = [Death::BeforeSaving, Death::AfterSaving, Death::AfterDoing];
                    world.dies = deaths.into_iter().nth(dice.roll(18) as usize);
                    world.go_on(SignedDuration::from_mins(dice.roll(240) as i64));
                    // Whoever wants something asks once more if the host dies before it has answered.
                    world.dies = None;
                }
            }
            for (index, id) in ALL.into_iter().enumerate() {
                let will = wills[index];
                let is_archived = world.is_archived && index % 2 == 1;
                let is_lost = will.is_laptops && world.lost.is_some();
                let is_unwanted = will.is_removed || will.is_paused || is_archived || is_lost;
                let is_on = world.host.find(id).is_some_and(|it| it.definition.enabled);
                unwanted += u32::from(is_unwanted);
                assert!(
                    !is_on || !is_unwanted,
                    "seed {seed}, step {step}, {id}: {will:?}"
                );
            }
        }

        (world.agent.how, world.agent.leaves) = (End::Completed, None);
        world.go_on(SignedDuration::from_mins(10));
        world.archive(false);
        for (id, will) in ALL.into_iter().zip(wills) {
            let is_lost = will.is_laptops && world.lost.is_some();
            if will.is_removed || will.is_paused || is_lost {
                continue;
            }
            again += u32::from(!world.host.find(id).unwrap().definition.enabled);
            // An old run may just be at work, because something in its background has ended.
            let mut tries = 0;
            while world
                .run_by_hand(id, &format!("last {tries}"), None)
                .is_err()
            {
                tries += 1;
                assert!(tries < 10, "seed {seed}, {id}: {:#?}", world.host.find(id));
                world.go_on(SignedDuration::from_mins(5));
            }
            world.go_on(SignedDuration::from_mins(10));
            let it = world.host.find(id).unwrap();
            assert!(it.definition.enabled, "seed {seed}, {id}: {:?}", it.problem);
        }
    }
    assert!(unwanted > 5000 && again > 100, "{unwanted}, {again}");
}
