//! Which sessions the agents of others have started. In the list, they're below those, and the same can happen to
//! all of them at once.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    iter::successors,
    ops::Deref,
};

use ahp_types::{common::ROOT_RESOURCE_URI, state::SessionSummary};
use sepulkit_link::extension::{Along, GOES_ALONG, GoesAlong};

use crate::{
    link::{Link, Result, Talk},
    work::{self, count, describe_row, describe_starter, is_archived, is_busy, short_id, starter},
};

/// A session, and how many of the others are above it.
type Row = (usize, SessionSummary);

/// The sessions in the same order, but what an agent has started comes right after its own session. They're where the
/// first one of them was.
fn in_families(list: Vec<SessionSummary>) -> Vec<Row> {
    let parents = parents(&list);
    // Where the first one is of each and everything below it.
    let mut first = vec![None; list.len()];
    for index in 0..list.len() {
        let mut at = Some(index);
        while let Some(it) = at.filter(|it| first[*it].is_none()) {
            first[it] = Some(index);
            at = parents[it];
        }
    }
    let mut below: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
    for (index, parent) in parents.iter().enumerate() {
        below.entry(*parent).or_default().push(index);
    }
    // The next one is always the last.
    for all in below.values_mut() {
        all.sort_by_key(|it| Reverse(first[*it]));
    }
    let mut list: Vec<_> = list.into_iter().map(Some).collect();
    let mut rows = Vec::with_capacity(list.len());
    let mut levels = vec![below.remove(&None).unwrap_or_default()];
    while let Some(level) = levels.last_mut() {
        let Some(index) = level.pop() else {
            levels.pop();
            continue;
        };
        rows.extend(list[index].take().map(|it| (levels.len() - 1, it)));
        levels.push(below.remove(&Some(index)).unwrap_or_default());
    }
    rows
}

/// For each session, where the one is whose agent has started it.
fn parents(list: &[SessionSummary]) -> Vec<Option<usize>> {
    let places = list.iter().enumerate();
    let places: HashMap<_, _> = places.map(|(index, it)| (&it.resource, index)).collect();
    let parent = |summary| places.get(&starter(summary)?.session?).copied();
    let mut parents: Vec<_> = list.iter().map(parent).collect();
    // No two of them can have started each other. But if a file says so, one of them has to be at the top.
    for index in 0..list.len() {
        let mut above = successors(parents[index], |it| parents[*it]).take(list.len());
        if above.any(|it| it == index) {
            parents[index] = None;
        }
    }
    parents
}

/// The list without the archived ones. But if something below one of them isn't archived, that one stays.
pub fn without_archived(mut list: Vec<SessionSummary>) -> Vec<SessionSummary> {
    let parents = parents(&list);
    let mut stays: Vec<_> = list.iter().map(|it| !is_archived(it)).collect();
    for index in 0..list.len() {
        let mut at = parents[index].filter(|_| stays[index]);
        while let Some(it) = at.filter(|it| !stays[*it]) {
            stays[it] = true;
            at = parents[it];
        }
    }
    let mut stays = stays.into_iter();
    list.retain(|_| stays.next() == Some(true));
    list
}

/// A line for each of these. `all` are the URIs of all that there are, if the host knows them by now.
pub fn describe_list(
    link: &Link,
    list: Vec<SessionSummary>,
    all: Option<&HashSet<String>>,
) -> Vec<String> {
    describe(link, &in_families(list), all)
}

fn describe(link: &Link, rows: &[Row], all: Option<&HashSet<String>>) -> Vec<String> {
    let line = |(level, summary): &Row| {
        // If it's below that one, everybody sees it.
        let starter = starter(summary).filter(|_| *level == 0).map(|starter| {
            let session = starter.session.as_ref();
            let is_gone = session.zip(all).is_some_and(|(it, all)| !all.contains(it));
            let gone = if is_gone { ", which was deleted" } else { "" };
            format!("{}{gone}", describe_starter(&starter))
        });
        describe_row(link, summary, *level, starter)
    };
    rows.iter().map(line).collect()
}

/// Sessions that the user has named.
#[derive(Default)]
pub struct Chosen {
    /// The ones that it's about. Whatever is below another one comes after that.
    rows: Vec<Row>,
    /// What else is below them.
    rest: Vec<SessionSummary>,
    /// How many of them the user has named. They can name one twice, for example with its ID and its title.
    named: usize,
}

impl Chosen {
    /// With everything below them if it's `recursive`.
    pub async fn find(link: &mut Link, names: &[String], recursive: bool) -> Result<Self> {
        let mut named = HashSet::new();
        for name in names {
            named.insert(work::find_session(link, name).await?.session);
        }
        let sessions = match recursive {
            true => link.complete_list().await?,
            false => link.list().await?,
        };
        let mut chosen = Self {
            named: named.len(),
            ..Self::default()
        };
        // The level of the one that's named, as long as the next ones are below it.
        let mut top = None;
        for (level, summary) in in_families(sessions.items) {
            let is_named = named.contains(&summary.resource);
            top = top.filter(|top| level > *top);
            top = top.or(is_named.then_some(level));
            match top {
                Some(top) if is_named || recursive => chosen.rows.push((level - top, summary)),
                Some(_) => chosen.rest.push(summary),
                None => {}
            }
        }
        Ok(chosen)
    }

    /// What's below others comes before those, so nothing is ever left over.
    pub fn talks(&self) -> impl Iterator<Item = Talk> {
        let rows = self.rows.iter().rev();
        rows.map(|(_, summary)| Talk::new(&summary.resource))
    }

    /// Leaves out those that are where they should be.
    pub fn keep_if_archived(mut self, is_archived: bool) -> Self {
        self.rows
            .retain(|(_, it)| work::is_archived(it) == is_archived);
        self
    }

    /// Whether the user hasn't named all of them.
    pub fn has_others(&self) -> bool {
        self.rows.len() > self.named
    }

    pub fn describe(&self, link: &Link) -> Vec<String> {
        describe(link, &self.rows, None)
    }

    /// What the user should know before all of them go.
    pub fn before_deleting(&self) -> String {
        let all = self.rows.len();
        let copies = self.rows.iter().filter(|(_, it)| !work::was_used_here(it));
        let mut text = match copies.count() {
            0 if all == 1 => "This deletes it for good.".to_owned(),
            0 => format!("This deletes all {all} for good."),
            copies if copies == all => {
                "They stay in GitHub Copilot, but Sepulkit won't show them any more.".to_owned()
            }
            _ => format!(
                "This deletes all {all} for good. But those of GitHub Copilot stay there, and only Sepulkit \
                 won't show them any more."
            ),
        };
        if self.rows.iter().any(|(_, it)| is_busy(it)) {
            text.push_str(" What's still at work stops.");
        }
        text
    }

    pub fn is_single(&self) -> bool {
        self.rows.len() == 1
    }

    /// What goes, too, if the user wants that: what's in the folders of chats.
    pub async fn files(&self, link: &mut Link) -> Result<Files> {
        let has_folder = |(_, it): &Row| work::extra(it).chat_folder.is_some();
        if !self.rows.iter().any(has_folder) {
            return Ok(Files::default());
        }
        let sessions = self.rows.iter().map(|(_, it)| it.resource.clone());
        let params = GoesAlong {
            channel: ROOT_RESOURCE_URI.into(),
            sessions: sessions.collect(),
        };
        link.request(GOES_ALONG, params).await.map(Files)
    }

    /// What the user should know if these are gone, and what's below them isn't.
    pub fn about_the_rest(&self) -> Option<String> {
        let ids = self
            .rest
            .iter()
            .map(|it| short_id(Talk::new(&it.resource).id()).to_owned());
        let ids: Vec<_> = ids.collect();
        let are = if ids.len() == 1 { "is" } else { "are" };
        let number = count(ids.len() as u32, "session", "sessions");
        let text = || {
            format!(
                "! {number} below that {are} still there: {}",
                ids.join(", ")
            )
        };
        (!ids.is_empty()).then(text)
    }
}

/// What goes together with sessions.
#[derive(Default)]
pub struct Files(Along);

impl Deref for Files {
    type Target = Along;

    fn deref(&self) -> &Along {
        &self.0
    }
}

impl Files {
    /// What the user should know before that. `None` if there's nothing.
    pub fn describe(&self, is_single: bool) -> Option<String> {
        /// So that it's still a sentence.
        const MOST: usize = 5;
        let mut names: Vec<_> = self.names.iter().take(MOST).cloned().collect();
        let more = self.count.saturating_sub(names.len());
        names.extend((more > 0).then(|| format!("{more} more")));
        let last = names.pop()?;
        let names = match names.is_empty() {
            true => last,
            false => format!("{} and {last}", names.join(", ")),
        };
        Some(match is_single {
            true => format!("What's in its folder goes with it: {names}."),
            false => format!("What's in the folders of chats goes with them: {names}."),
        })
    }
}

#[cfg(test)]
mod tests {
    use ahp_types::state::SessionStatus;
    use serde_json::json;

    use super::*;

    /// A session, and the one whose agent has started it.
    fn session(id: &str, by: &str) -> SessionSummary {
        let starter = json!({ "session": format!("ahp-session:/{by}"), "title": by });
        let extra = json!({ "sepulkit": { "startedBy": (!by.is_empty()).then_some(starter) } });
        let is_archived = id.ends_with('_');
        serde_json::from_value(json!({
            "resource": format!("ahp-session:/{id}"), "provider": "sepulkit", "title": id, "createdAt": "",
            "modifiedAt": "", "status": if is_archived { SessionStatus::IsArchived.0 } else { 0 },
            "_meta": extra,
        }))
        .unwrap()
    }

    /// From a text such as `b<a a`.
    fn sessions(all: &str) -> Vec<SessionSummary> {
        let all = all.split_whitespace();
        let all = all.map(|it| it.split_once('<').unwrap_or((it, "")));
        all.map(|(id, by)| session(id, by)).collect()
    }

    fn arranged(all: &str) -> String {
        let rows = in_families(sessions(all)).into_iter();
        let rows = rows.map(|(level, it)| format!("{}{}", "-".repeat(level), it.title));
        rows.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn what_an_agent_has_started_is_below_its_session() {
        assert_eq!(arranged("a b c"), "a b c");
        assert_eq!(arranged("a c<b b d<b"), "a b -c -d");
        // The latest one of them decides, on each level.
        assert_eq!(arranged("x e<d a b<a c<a d<a"), "x a -d --e -b -c");
        // Somebody has deleted that one.
        assert_eq!(arranged("b<a c<b"), "b -c");
        assert_eq!(arranged("a<b x b<a"), "a -b x");
    }

    #[test]
    fn the_user_knows_which_files_go_with_a_chat() {
        let say = |names: &str, count| {
            let names = names.split_whitespace().map(str::to_owned).collect();
            let along = Files(Along {
                names,
                count,
                ..Along::default()
            });
            along.describe(true).unwrap_or_default()
        };
        assert_eq!(say("", 0), "");
        assert_eq!(say("a", 1), "What's in its folder goes with it: a.");
        assert!(say("a b c", 3).ends_with(": a, b and c."));
        assert!(say("a b c d e f", 9).ends_with(": a, b, c, d, e and 4 more."));
    }

    #[test]
    fn an_archived_one_stays_above_others() {
        let left = |all: &str| {
            let left = without_archived(sessions(all)).into_iter();
            left.map(|it| it.title).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(left("a b_ c_<a"), "a");
        assert_eq!(left("c<b_ b_<a_ a_ d_<a_"), "c b_ a_");
    }
}
