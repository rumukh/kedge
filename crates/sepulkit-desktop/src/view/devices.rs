//! The page about other devices: those whose sessions the user works with from here, and those from
//! which somebody can work here.
//!
//! Two devices get to know each other with a code. One shows it, and the user enters it on the
//! other one. Nothing listens to the network before the user wants to let somebody in.

use std::{collections::HashMap, time::Instant};

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
    },
    div,
};
use jiff::{Timestamp, Zoned};
use sepulkit_link::{
    client::Failure,
    devices::{DEVICES, PairedDevice, PairingCode, Rights, TakenBack},
    remote::{invitation::Invitation, key::DeviceId},
};
use sepulkit_transcript::safe;

use super::{
    autostart::StartWithWindows,
    commands,
    files::open_address,
    hosts::{Changed, Hosts, Show},
    icon::Icon,
    latest,
    look::Look as _,
    squares::Shape,
};
use crate::{
    devices::{Ended, EndedIn, addresses, plain},
    host::{Host, News},
    key::{HostId, SessionKey},
    link::Connection,
    words,
};

/// These ask the user when a program begins to listen to the network.
const ASKS: Option<&str> = match (cfg!(windows), cfg!(target_os = "macos")) {
    (true, _) => Some("Windows"),
    (_, true) => Some("macOS"),
    _ => None,
};

/// What the user has to know before a device may do less.
const ENDS: &str = "What it has started ends as well: its waiting prompts, the agents that are \
                    working on one of its prompts, and commands that it has approved.";

/// What to do about a device that somebody else has had.
const LOST_DEVICE: &str =
    "https://github.com/rumukh/sepulkit/blob/main/docs/server.md#a-lost-device";

pub struct DevicesPage {
    hosts: Entity<Hosts>,
    /// Where the other device is, and the code that it shows.
    address: Entity<InputState>,
    code: Entity<InputState>,
    /// The two are just getting to know each other.
    pairing: Option<Task<()>>,
    /// How that has ended.
    paired: Option<Result<SharedString, SharedString>>,
    /// The code with which another device gets in here.
    shown: Option<Shown>,
    changed: Option<Change>,
    renaming: Option<Renaming>,
    /// The hosts that tell who gets in there. Those that aren't there do it later.
    followed: HashMap<HostId, Task<()>>,
    /// Who this computer is for the others.
    me: Option<DeviceId>,
    asking: Option<Task<()>>,
    autostart: Entity<StartWithWindows>,
    _subscriptions: Vec<Subscription>,
}

enum Shown {
    /// The host is making it.
    Coming { _task: Task<()> },
    Code {
        code: PairingCode,
        /// The same for a camera. Without a network, there's nothing that it could lead to.
        shape: Option<Shape>,
    },
}

impl Shown {
    fn code(code: PairingCode) -> Self {
        let squares = || {
            let addresses = code.addresses.iter().map(|it| it.parse());
            let addresses: Vec<_> = addresses.collect::<Result<_, _>>().ok()?;
            let is_reachable = !addresses.is_empty();
            let invitation = Invitation::new(code.code.parse().ok()?, addresses);
            invitation.squares().filter(|_| is_reachable)
        };
        let shape = squares().map(|squares| Shape::new(&squares));
        Self::Code { code, shape }
    }
}

/// How the last change of who gets in has ended.
struct Change {
    /// Where that was.
    host: HostId,
    result: Result<SharedString, SharedString>,
    /// What had to end because of it, if the host says so.
    ended: Option<Ended>,
}

impl Change {
    fn here(result: Result<SharedString, SharedString>) -> Self {
        Self {
            host: HostId::here(),
            result,
            ended: None,
        }
    }
}

/// Which device gets another name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Named {
    /// One that the user works with from here.
    Known(HostId),
    /// One that gets in there.
    Guest(HostId, DeviceId),
}

struct Renaming {
    which: Named,
    input: Entity<InputState>,
    _heard: Subscription,
}

impl DevicesPage {
    pub fn open(hosts: &Entity<Hosts>, window: &mut Window, cx: &mut App) {
        hosts.update(cx, |hosts, _| hosts.forget_latest());
        let page = cx.new(|cx| Self::new(hosts.clone(), window, cx));
        let address = page.read(cx).address.focus_handle(cx);
        window.open_dialog(cx, move |dialog, _, cx| {
            let width = cx.space(48.0);
            // Otherwise, Enter in a field would close it.
            let dialog = dialog.on_ok(|_, _, _| false);
            dialog.title("Devices").width(width).child(page.clone())
        });
        // Otherwise, it would be the first button.
        window.focus(&address, cx);
    }

    pub fn new(hosts: Entity<Hosts>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let address = field("Address, such as 192.168.1.20", cx);
        let code = field("Code, such as K7QF-3M9T-XW2B-8HNC", cx);
        let autostart = StartWithWindows::new(window, cx);
        let subscriptions = vec![
            cx.observe(&autostart, |_, _, cx| cx.notify()),
            cx.subscribe(&hosts, |this, _, changed: &Changed, cx| {
                match changed.news {
                    News::Guests => this.look_at_code(cx),
                    News::Device | News::Connection => this.follow(cx),
                    News::About => {}
                    _ => return,
                }
                cx.notify();
            }),
            cx.subscribe_in(&address, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let code = this.code.focus_handle(cx);
                    window.focus(&code, cx);
                }
                InputEvent::Change => this.paired = None,
                _ => {}
            }),
            cx.subscribe_in(&code, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.pair(window, cx),
                InputEvent::Change => this.paired = None,
                _ => {}
            }),
            cx.on_release(Self::end),
        ];
        let mut page = Self {
            hosts,
            address,
            code,
            pairing: None,
            paired: None,
            shown: None,
            changed: None,
            renaming: None,
            followed: HashMap::new(),
            me: None,
            asking: None,
            autostart,
            _subscriptions: subscriptions,
        };
        page.follow(cx);
        page
    }

    /// Asks all hosts who gets in there, as soon as they're there.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let hosts = self.hosts.read(cx);
        if self.asking.is_none() && hosts.places().count() > 1 {
            let me = hosts.own_id(cx);
            self.asking = Some(cx.spawn(async move |this, cx| {
                let me = me.await;
                let _ = this.update(cx, |this, cx| {
                    this.me = me;
                    cx.notify();
                });
            }));
        }
        let new: Vec<_> = self
            .hosts
            .read(cx)
            .places()
            .filter(|host| !self.followed.contains_key(&host.id))
            .map(|host| (host.id.clone(), host.link.clone()))
            .collect();
        for (id, link) in new {
            let ask = cx.background_spawn(async move {
                if let Err(problem) = link.subscribe(DEVICES, None).await {
                    tracing::warn!("a host doesn't say which devices it knows: {problem}");
                }
            });
            self.followed.insert(id, ask);
        }
    }

    /// Nobody sees this page any more, and a code that nobody sees shouldn't be good.
    fn end(&mut self, cx: &mut App) {
        self.take_code_back(cx);
        let hosts = self.hosts.clone();
        for (id, _) in self.followed.drain() {
            hosts.update(cx, |hosts, _| hosts.get_mut(&id).close(DEVICES));
        }
    }

    fn here<'a>(&self, cx: &'a App) -> &'a Host {
        self.hosts.read(cx).here()
    }
}

/// Working with another device from here.
impl DevicesPage {
    fn pair(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pairing.is_some() {
            return;
        }
        let (address, code) = (self.address.read(cx).value(), self.code.read(cx).value());
        let entered = addresses(&address).and_then(|all| Ok((all, code.parse()?)));
        let (addresses, code) = match entered {
            Ok(entered) => entered,
            Err(problem) => {
                self.paired = Some(Err(plain(&problem).into()));
                return cx.notify();
            }
        };
        let pairing = self
            .hosts
            .update(cx, |hosts, cx| hosts.pair(addresses, code, cx));
        self.paired = None;
        self.pairing = Some(cx.spawn_in(window, async move |this, cx| {
            let done = pairing.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.pairing = None;
                this.paired = Some(match done {
                    Ok(device) => {
                        for field in [&this.address, &this.code] {
                            field.update(cx, |field, cx| field.set_value("", window, cx));
                        }
                        let name = &device.name;
                        Ok(match device.rights {
                            Rights::Full => format!("Paired with {name}. Its sessions are in the list."),
                            Rights::ViewOnly => format!(
                                "Paired with {name}. Its sessions are in the list, but you can only \
                                 watch them."
                            ),
                        }
                        .into())
                    }
                    Err(problem) => Err(plain(&problem).into()),
                });
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The other device doesn't know this one any more.
    fn pair_again(&mut self, id: &HostId, window: &mut Window, cx: &mut Context<Self>) {
        let device = self.hosts.read(cx).get(id).device.as_ref();
        let address = device.and_then(|device| device.address.clone());
        self.address.update(cx, |field, cx| {
            field.set_value(address.unwrap_or_default(), window, cx);
        });
        self.paired = None;
        let code = self.code.focus_handle(cx);
        window.focus(&code, cx);
        cx.notify();
    }

    fn ask_to_forget(&self, id: &HostId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.hosts.read(cx).get(id).place().map(str::to_owned) else {
            return;
        };
        let (this, id) = (cx.weak_entity(), id.clone());
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, id) = (this.clone(), id.clone());
            dialog
                .title(format!("Forget {name}?"))
                .description(format!(
                    "Its sessions go from the list, but nothing changes there. Prompts that still \
                     wait for it aren't sent. {name} still lets this computer in, until you lock it \
                     out there."
                ))
                .show_cancel(true)
                .ok_text("Forget it")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.forget(&id, cx));
                    true
                })
        });
    }

    fn forget(&mut self, id: &HostId, cx: &mut Context<Self>) {
        let Some(device) = id.device() else { return };
        self.change_list(cx, move |known| {
            known
                .forget(&device)
                .map_err(|error| words::problem(&error))
        });
    }

    /// Changes the list of devices that the user works with from here.
    fn change_list(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&sepulkit_link::remote::known::Known) -> Result<(), String> + Send + 'static,
    ) {
        self.paired = None;
        let done = self
            .hosts
            .update(cx, |hosts, cx| hosts.change_devices(change, cx));
        cx.spawn(async move |this, cx| {
            if let Err(problem) = done.await {
                let _ = this.update(cx, |this, cx| {
                    this.paired = Some(Err(plain(&problem).into()));
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

/// Who gets in.
impl DevicesPage {
    fn show_code(&mut self, rights: Rights, cx: &mut Context<Self>) {
        self.changed = None;
        let link = self.here(cx).link.clone();
        let code = cx.background_spawn(async move { link.make_code(rights).await });
        let task = cx.spawn(async move |this, cx| {
            let code = code.await;
            let _ = this.update(cx, |this, cx| {
                match code {
                    Ok(code) => this.shown = Some(Shown::code(code)),
                    Err(problem) => {
                        this.shown = None;
                        let problem = plain(&problem.to_string());
                        this.changed = Some(Change::here(Err(problem.into())));
                    }
                }
                cx.notify();
            });
        });
        self.shown = Some(Shown::Coming { _task: task });
        cx.notify();
    }

    /// Whether somebody has used the code that's on the screen, or it isn't good any more.
    fn look_at_code(&mut self, cx: &mut Context<Self>) {
        let Some(Shown::Code { code, .. }) = &self.shown else {
            return;
        };
        let Some(guests) = &self.here(cx).guests else {
            return;
        };
        let pairing = guests.pairing.as_ref();
        let result = match pairing.filter(|pairing| pairing.id == code.id) {
            Some(pairing) => {
                let Some(user) = &pairing.used_by else { return };
                let device = guests.devices.iter().find(|device| device.id == *user);
                let name = device.map_or("The other device", |device| &device.name);
                Ok(format!("{name} is paired now.").into())
            }
            None => Err("The code isn't good any more. Make another one.".into()),
        };
        self.shown = None;
        self.changed = Some(Change::here(result));
    }

    fn take_code_back(&mut self, cx: &mut App) {
        let Some(Shown::Code { code, .. }) = self.shown.take() else {
            return;
        };
        let link = self.here(cx).link.clone();
        cx.background_spawn(async move {
            if let Err(problem) = link.take_code_back(&code.id).await {
                tracing::warn!("can't take a code back: {problem}");
            }
        })
        .detach();
    }

    /// Changes something about who gets in on this host.
    fn change_guests<F>(&mut self, host: HostId, work: F, done: String, cx: &mut Context<Self>)
    where
        F: Future<Output = Result<Option<TakenBack>, Failure>> + Send + 'static,
    {
        self.changed = None;
        let work = cx.background_spawn(work);
        cx.spawn(async move |this, cx| {
            let (result, ended) = match work.await {
                Ok(taken) => (Ok(done.into()), taken.as_ref().map(Ended::from)),
                Err(problem) => (Err(plain(&problem.to_string()).into()), None),
            };
            let _ = this.update(cx, |this, cx| {
                this.changed = Some(Change {
                    host,
                    result,
                    ended,
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn set_rights(&mut self, id: &HostId, device: &PairedDevice, cx: &mut Context<Self>) {
        let name = &device.name;
        let on = self.hosts.read(cx).get(id).on();
        let (rights, done) = match device.rights {
            Rights::Full => (Rights::ViewOnly, format!("{name} can only watch now{on}.")),
            Rights::ViewOnly => (Rights::Full, format!("{name} has full control now{on}.")),
        };
        let link = self.hosts.read(cx).get(id).link.clone();
        let device = device.id.clone();
        let change = async move { link.change_guest(device, None, Some(rights)).await };
        self.change_guests(id.clone(), change, done, cx);
    }

    fn ask_to_let_watch(
        &self,
        id: &HostId,
        device: &PairedDevice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = self.hosts.read(cx).get(id).on();
        let (this, id, device) = (cx.weak_entity(), id.clone(), device.clone());
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, id, device) = (this.clone(), id.clone(), device.clone());
            dialog
                .title(format!("Only let {} watch{on}?", device.name))
                .description(format!(
                    "It still sees everything, but it can't change anything any more. {ENDS}"
                ))
                .show_cancel(true)
                .ok_text("Only let it watch")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_rights(&id, &device, cx));
                    true
                })
        });
    }

    fn ask_to_lock_out(
        &self,
        id: &HostId,
        device: &PairedDevice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = self.hosts.read(cx).get(id).on();
        let (this, id, device) = (cx.weak_entity(), id.clone(), device.clone());
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, id, device) = (this.clone(), id.clone(), device.clone());
            dialog
                .title(format!("Lock out {}{on}?", device.name))
                .description(format!(
                    "From this moment on, it doesn't get in any more. {ENDS} If somebody else has \
                     used it, there's more to do. The end of this page leads to what that is."
                ))
                .show_cancel(true)
                .ok_text("Lock it out")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.lock_out(&id, &device, cx));
                    true
                })
        });
    }

    fn lock_out(&mut self, id: &HostId, device: &PairedDevice, cx: &mut Context<Self>) {
        let host = self.hosts.read(cx).get(id);
        let guests = host.guests.iter().flat_map(|guests| &guests.devices);
        let others = match guests.count() {
            ..=1 => "",
            _ => " Look at who else gets in, and lock out those that aren't yours.",
        };
        let done = format!("{} is locked out{}.{others}", device.name, host.on());
        let (link, device) = (host.link.clone(), device.id.clone());
        let lock_out = async move { link.lock_out(device).await };
        self.change_guests(id.clone(), lock_out, done, cx);
    }
}

/// Other names.
impl DevicesPage {
    fn rename(&mut self, which: Named, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx));
        let heard = cx.subscribe(&input, |this, _, event, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.end_renaming(true, cx),
            _ => {}
        });
        input.update(cx, |input, cx| {
            input.set_value(name.to_owned(), window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.renaming = Some(Renaming {
            which,
            input,
            _heard: heard,
        });
        cx.notify();
    }

    fn end_renaming(&mut self, is_wanted: bool, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        cx.notify();
        let name = renaming.input.read(cx).value().trim().to_owned();
        if !is_wanted || name.is_empty() {
            return;
        }
        match renaming.which {
            Named::Known(id) => {
                let Some(device) = id.device() else { return };
                self.change_list(cx, move |known| known.rename(&device, &name).map(drop));
            }
            Named::Guest(id, device) => {
                let link = self.hosts.read(cx).get(&id).link.clone();
                let done = format!("Its name is {name} now.");
                let change = async move { link.change_guest(device, Some(name), None).await };
                self.change_guests(id, change, done, cx);
            }
        }
    }
}

/// How it looks.
impl DevicesPage {
    fn title(title: impl Into<SharedString>) -> Div {
        div().font_weight(FontWeight::MEDIUM).child(title.into())
    }

    fn about(text: impl Into<SharedString>, cx: &App) -> Div {
        div()
            .text_size(cx.small())
            .text_color(cx.quiet())
            .child(text.into())
    }

    fn result(result: Option<&Result<SharedString, SharedString>>, cx: &App) -> Option<Div> {
        let (text, color) = match result? {
            Ok(text) => (text, cx.theme().foreground),
            Err(text) => (text, cx.theme().danger),
        };
        let line = div().text_size(cx.small()).text_color(color);
        Some(line.child(text.clone()))
    }

    /// How the last change on this host has ended, and what has ended with it.
    fn outcome(&self, id: &HostId, cx: &mut Context<Self>) -> Option<Div> {
        let change = self.changed.as_ref().filter(|change| change.host == *id)?;
        let result = Self::result(Some(&change.result), cx).map(|line| {
            let (Ok(text) | Err(text)) = change.result.clone();
            let line = line.id("outcome").test_support();
            div().child(line.role(Role::Label).aria_label(text))
        });
        let Some(ended) = &change.ended else {
            return result;
        };
        let intro =
            (!ended.sessions.is_empty()).then(|| Self::about("What it had started has ended:", cx));
        let sessions = ended.sessions.iter().enumerate();
        let sessions = sessions.map(|(index, it)| {
            let EndedIn {
                session,
                title,
                what,
            } = it;
            let key = SessionKey::new(id, session);
            let show = Button::new(("ended", index))
                .ghost()
                .xsmall()
                .label("Show")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let wanted = Show(key.clone());
                    this.hosts.update(cx, |_, cx| cx.emit(wanted));
                }));
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(cx.space(0.6))
                .child(
                    div()
                        .flex_none()
                        .max_w(cx.space(14.0))
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(title.clone()),
                )
                .child(Self::about(what.clone(), cx).flex_1().min_w_0())
                .child(show)
        });
        let sessions: Vec<Div> = sessions.collect();
        let others = ended.others.iter().cloned();
        let others: Vec<Div> = others.map(|text| Self::about(text, cx)).collect();
        let lines = div().w_full().flex().flex_col().gap(cx.space(0.4));
        Some(
            lines
                .children(result)
                .children(intro)
                .children(sessions)
                .children(others),
        )
    }

    /// A device, what's to say about it, and what the user can do.
    fn row(
        &self,
        which: Named,
        name: &str,
        state: String,
        buttons: Vec<Button>,
        cx: &mut Context<Self>,
    ) -> Div {
        let renaming = self.renaming.as_ref().filter(|it| it.which == which);
        let title: AnyElement = match renaming {
            Some(renaming) => div()
                .w(cx.space(14.0))
                .key_context(commands::TITLE)
                .on_action(cx.listener(|this, _: &commands::Leave, _, cx| {
                    this.end_renaming(false, cx);
                }))
                .child(Input::new(&renaming.input).small())
                .into_any_element(),
            None => div()
                .flex_none()
                .max_w(cx.space(14.0))
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(name.to_owned())
                .into_any_element(),
        };
        let index = self.index_of(&which, cx);
        let old = name.to_owned();
        let rename = Button::new(("rename", index))
            .ghost()
            .xsmall()
            .icon(Icon::Pencil.in_button())
            .tooltip("Give it another name")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.rename(which.clone(), &old, window, cx);
            }));
        div()
            .w_full()
            .min_h(cx.space(2.1))
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .child(Icon::Device.show(cx.space(1.1), cx.quiet()))
            .child(title)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(cx.small())
                    .text_color(cx.quiet())
                    .child(state),
            )
            .children(renaming.is_none().then_some(rename))
            .children(buttons)
    }

    /// Each row has buttons of its own, and they need different names.
    fn index_of(&self, which: &Named, cx: &App) -> usize {
        let hosts = self.hosts.read(cx);
        let known = hosts.iter().map(|host| Named::Known(host.id.clone()));
        let guests = hosts.iter().flat_map(|host| {
            let devices = host.guests.iter().flat_map(|guests| &guests.devices);
            devices.map(|device| Named::Guest(host.id.clone(), device.id.clone()))
        });
        let mut all = known.chain(guests);
        all.position(|it| it == *which).unwrap_or_default()
    }

    /// Those that the user works with from here.
    fn known(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let now = Zoned::now();
        let hosts = self.hosts.read(cx).iter();
        let hosts: Vec<_> = hosts
            .filter_map(|host| {
                let state = describe(host, &now)?;
                let (id, name) = (host.id.clone(), host.place()?.to_owned());
                Some((id, name, state, host.is_locked_out()))
            })
            .collect();
        let rows = hosts.into_iter().map(|(id, name, state, is_out)| {
            let which = Named::Known(id.clone());
            let index = self.index_of(&which, cx);
            let again = is_out.then(|| {
                let id = id.clone();
                Button::new(("pair-again", index))
                    .outline()
                    .xsmall()
                    .label("Pair again")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pair_again(&id, window, cx);
                    }))
            });
            let (update, latest) = self.latest(&id, index, cx);
            let forget = Button::new(("forget", index))
                .ghost()
                .xsmall()
                .label("Forget…")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.ask_to_forget(&id, window, cx);
                }));
            let buttons = again.into_iter().chain(update).chain([forget]).collect();
            let row = self.row(which, &name, state, buttons, cx);
            div().w_full().flex().flex_col().child(row).children(latest)
        });
        rows.collect()
    }

    /// The way to the latest release of Sepulkit for this device, and what there's to say about it.
    fn latest(&self, id: &HostId, index: usize, cx: &App) -> (Option<Button>, Option<Div>) {
        let host = self.hosts.read(cx).get(id);
        if !host.can_change() || host.is_locked_out() {
            return (None, None);
        }
        let has_button = host.is_there(Instant::now()) || host.update.is_under_way();
        let button = has_button.then(|| latest::button(&self.hosts, id, ("update", index), cx));
        let text = host.update.text(host);
        let problem = host.update.problem.clone();
        let problem = problem.map(|problem| Err(problem.into()));
        let lines = (text.is_some() || problem.is_some()).then(|| {
            div()
                .w_full()
                // Below the name.
                .pl(cx.space(1.7))
                .pb(cx.space(0.4))
                .children(text.map(|text| Self::about(text, cx)))
                .children(Self::result(problem.as_ref(), cx))
        });
        (button.flatten().map(|button| button.xsmall()), lines)
    }

    /// Those that get in on this host.
    fn guests(&self, id: &HostId, cx: &mut Context<Self>) -> Vec<Div> {
        let guests = self.hosts.read(cx).get(id).guests.as_ref();
        let devices = guests.map_or_else(Vec::new, |guests| guests.devices.clone());
        let now = Zoned::now();
        let rows = devices.into_iter().map(|device| {
            let which = Named::Guest(id.clone(), device.id.clone());
            let index = self.index_of(&which, cx);
            let rights = {
                let (id, device) = (id.clone(), device.clone());
                let label = match device.rights {
                    Rights::Full => "Only let it watch…",
                    Rights::ViewOnly => "Give it full control",
                };
                Button::new(("rights", index))
                    .ghost()
                    .xsmall()
                    .label(label)
                    .on_click(cx.listener(move |this, _, window, cx| match device.rights {
                        Rights::Full => this.ask_to_let_watch(&id, &device, window, cx),
                        Rights::ViewOnly => this.set_rights(&id, &device, cx),
                    }))
            };
            let lock_out = {
                let (id, device) = (id.clone(), device.clone());
                Button::new(("lock-out", index))
                    .ghost()
                    .xsmall()
                    .label("Lock out…")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_to_lock_out(&id, &device, window, cx);
                    }))
            };
            let state = describe_guest(&device, &now);
            // Whoever locks themselves out can't take that back from here.
            match self.me.as_ref() == Some(&device.id) {
                true => {
                    let state = format!("this computer, {state}");
                    self.row(which, &device.name, state, Vec::new(), cx)
                }
                false => self.row(which, &device.name, state, vec![rights, lock_out], cx),
            }
        });
        rows.collect()
    }

    /// Where the user enters what the other device shows.
    fn entry(&self, cx: &mut Context<Self>) -> Div {
        let is_pairing = self.pairing.is_some();
        let button = Button::new("pair")
            .small()
            .primary()
            .label(if is_pairing { "Pairing…" } else { "Pair" })
            .disabled(is_pairing)
            .on_click(cx.listener(|this, _, window, cx| this.pair(window, cx)));
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(cx.space(0.5))
            .child(div().flex_1().child(Input::new(&self.address).small()))
            .child(div().flex_1().child(Input::new(&self.code).small()))
            .child(button)
    }

    fn work_there(&self, cx: &mut Context<Self>) -> Div {
        let how = "On the other device, run sepulkit pair, or open this page in Sepulkit. It shows an \
                   address and a code. Enter both here.";
        let known = self.known(cx);
        let entry = self.entry(cx);
        section(cx)
            .child(Self::title("Work with the sessions on another device"))
            .children(known)
            .child(Self::about(how, cx))
            .child(entry)
            .children(Self::result(self.paired.as_ref(), cx))
    }

    fn let_in(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let here = HostId::here();
        let guests = self.guests(&here, cx);
        let network = self.here(cx).guests.as_ref().map(|guests| &guests.network);
        let problem = network.and_then(|network| network.problem.clone());
        let is_closed = network.is_none_or(|network| network.port.is_none());
        let code = match &self.shown {
            Some(Shown::Code { code, shape }) => {
                let code = self.code_box(code, shape.as_ref(), window, cx);
                Some(code.into_any_element())
            }
            shown => {
                let is_coming = shown.is_some();
                let button = |id: &'static str, label: &'static str, rights: Rights| {
                    Button::new(id)
                        .outline()
                        .small()
                        .label(label)
                        .disabled(is_coming)
                        .on_click(cx.listener(move |this, _, _, cx| this.show_code(rights, cx)))
                };
                let full = button("let-in", "Let one in with full control", Rights::Full);
                let watch = button("let-watch", "Let one in to watch", Rights::ViewOnly);
                let buttons = div().flex().gap(cx.space(0.5)).child(full).child(watch);
                Some(buttons.into_any_element())
            }
        };
        let about = match (guests.is_empty(), is_closed) {
            (true, true) => {
                "So far, only you can work here, and Sepulkit doesn't listen to the network."
            }
            (true, false) => "So far, only you can work here.",
            (false, _) => "These devices get in:",
        };
        let restart = (!guests.is_empty()).then(|| {
            StartWithWindows::line(
                &self.autostart,
                "After a restart of this computer, they only reach it once Sepulkit is open.",
                "After a restart of this computer, they reach it as soon as you've signed in.",
                cx,
            )
        });
        // The user should know why.
        let warning = ASKS.filter(|_| is_closed && !matches!(self.shown, Some(Shown::Code { .. })));
        let warning = warning.map(|system| {
            let text = format!(
                "{system} may ask whether sepulkit-host may use the network. Allow it for private \
                 networks, or no other device can reach this one."
            );
            Self::about(text, cx)
        });
        section(cx)
            .child(Self::title(
                "Let another device work with the sessions here",
            ))
            .child(Self::about(about, cx))
            .children(guests)
            .children(restart.flatten())
            .children(warning)
            .children(code)
            .children(problem.map(|problem| {
                let line = div().text_size(cx.small()).text_color(cx.theme().danger);
                line.child(plain(&problem))
            }))
            .children(self.outcome(&here, cx))
    }

    /// What the user has to enter on the other device.
    fn code_box(
        &self,
        code: &PairingCode,
        shape: Option<&Shape>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let line = |title: &'static str, value: String| {
            div()
                .id(title)
                .test_support()
                .role(Role::Label)
                .aria_label(value.clone())
                .flex()
                .items_center()
                .gap(cx.space(0.8))
                .child(
                    div()
                        .w(cx.space(5.0))
                        .text_size(cx.small())
                        .text_color(cx.quiet())
                        .child(title),
                )
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .text_size(cx.space(1.2))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value),
                )
        };
        let (best, others) = match &code.addresses[..] {
            [best, others @ ..] => (best.clone(), others.join(", ")),
            [] => ("This computer isn't in a network.".into(), String::new()),
        };
        let until = code.expires_at.parse::<Timestamp>();
        let until = until.map(|until| words::since(until, &Zoned::now()));
        let how = match shape {
            Some(_) => "On a phone, open Sepulkit and scan this. On a computer",
            None => "On the other device",
        };
        let mut note = format!(
            "{how}, open this page in Sepulkit and enter both, or run sepulkit pair {best} there. The \
             code is for one device, and it's good until {}.",
            until.unwrap_or_default()
        );
        if !others.is_empty() {
            note.push_str(&format!(" If the address doesn't work, try {others}."));
        }
        let back = Button::new("take-back")
            .outline()
            .small()
            .label("Take it back")
            .on_click(cx.listener(|this, _, _, cx| {
                this.take_code_back(cx);
                cx.notify();
            }));
        let words = div()
            .flex_1()
            .min_w(cx.space(18.0))
            .flex()
            .flex_col()
            .gap(cx.space(0.5))
            .child(line("Address", best))
            .child(line("Code", code.code.clone()))
            .child(Self::about(note, cx))
            .child(div().flex().child(back));
        let shape = shape.map(|shape| {
            let label = "The address and the code, for the camera of a phone";
            shape.show(cx.space(12.0), label, window)
        });
        // In a narrow window, the squares are below the words.
        div()
            .w_full()
            .p(cx.space(0.8))
            .flex()
            .flex_wrap()
            .gap(cx.space(0.8))
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .child(words)
            .children(shape)
    }

    /// The same for other devices. So a lost one can be locked out everywhere.
    fn elsewhere(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let hosts = self.hosts.read(cx).places();
        let hosts: Vec<_> = hosts
            .filter_map(|host| {
                let is_there = host.is_connected() && host.guests.is_some();
                Some((host.id.clone(), host.place()?.to_owned(), is_there))
            })
            .collect();
        let sections = hosts.into_iter().filter_map(|(id, name, is_there)| {
            let change = self.changed.as_ref().filter(|change| change.host == id);
            // If something hasn't worked, that may be because the device isn't there any more.
            if !is_there && change.is_none_or(|change| change.result.is_ok()) {
                return None;
            }
            let outcome = self.outcome(&id, cx);
            let guests = match is_there {
                true => self.guests(&id, cx),
                false => Vec::new(),
            };
            let section = section(cx)
                .child(Self::title(format!("Who gets in on {name}")))
                .children(guests)
                .children(outcome);
            Some(section)
        });
        sections.collect()
    }
}

fn section(cx: &App) -> Div {
    div()
        .w_full()
        .py(cx.space(0.8))
        .flex()
        .flex_col()
        .gap(cx.space(0.5))
}

/// What there's to say about a device that the user works with from here. `None` for this computer.
fn describe(host: &Host, now: &Zoned) -> Option<String> {
    let device = host.device.as_ref()?;
    let state = match (&host.connection, device.seen) {
        (Connection::Connected { .. }, _) => "is there".to_owned(),
        (Connection::Starting | Connection::Lost { .. }, _) => "connecting…".into(),
        _ if host.is_locked_out() => "doesn't let you in".into(),
        (Connection::NoHost(_), Some(seen)) => {
            format!("isn't there, last seen {}", words::since(seen, now))
        }
        (Connection::NoHost(_), None) => "isn't there".into(),
    };
    let rights = match device.rights {
        Rights::Full => "",
        Rights::ViewOnly => ", you can only watch",
    };
    let address = device.address.as_ref();
    let address = address.map_or(String::new(), |address| format!(" · {address}"));
    let version = host.about.as_ref().map_or(String::new(), |about| {
        let running = about.running.as_ref();
        let version = running.map_or(&about.identity.version, |running| &running.name);
        format!(" · Sepulkit {}", safe::line(version))
    });
    Some(format!("{state}{rights}{address}{version}"))
}

fn describe_guest(device: &PairedDevice, now: &Zoned) -> String {
    let time = |time: &Option<String>| {
        let time = time.as_ref()?.parse::<Timestamp>().ok()?;
        Some(words::since(time, now))
    };
    let rights = match device.rights {
        Rights::Full => "full control",
        Rights::ViewOnly => "only watches",
    };
    let state = match (time(&device.connected_since), time(&device.last_seen)) {
        (Some(since), _) => format!("connected since {since}"),
        (None, Some(seen)) => format!("last seen {seen}"),
        (None, None) => "hasn't connected yet".into(),
    };
    let by = device.paired_by.as_ref();
    let by = by.map_or(String::new(), |by| format!(", let in by {by}"));
    format!("{rights} · {state}{by}")
}

impl Render for DevicesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.theme().border;
        let there = self.work_there(cx);
        let here = self.let_in(window, cx);
        let others = self.elsewhere(cx);
        let line = || div().w_full().h_px().bg(color);
        let lost = Button::new("lost")
            .link()
            .small()
            .label("What to do about a lost device")
            .on_click(|_, _, cx| open_address(LOST_DEVICE, cx));
        div()
            .w_full()
            .flex()
            .flex_col()
            .text_size(cx.theme().font_size)
            .child(there)
            .child(line())
            .child(here)
            .children(
                others
                    .into_iter()
                    .map(|other| div().w_full().child(line()).child(other)),
            )
            .child(line())
            .child(div().pt(cx.space(0.5)).flex().child(lost))
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_link::client::NOT_WELCOME;
    use serde_json::json;

    use super::*;
    use crate::{
        host::Device,
        link::{Link, Update},
    };

    fn server(rights: Rights) -> Host {
        let device = Device {
            name: "server".into(),
            rights,
            seen: Some("2026-06-10T14:05:00Z".parse().unwrap()),
            is_paired: true,
            address: Some("192.168.1.20".into()),
        };
        Host::there(HostId::nobody(), Link::to_nowhere(), device)
    }

    #[test]
    fn each_device_says_how_it_is() {
        let time: Zoned = "2026-06-10T15:00:00+00:00[UTC]".parse().unwrap();
        let mut host = server(Rights::Full);
        let now = |host: &Host| describe(host, &time).unwrap();
        assert_eq!(now(&host), "connecting… · 192.168.1.20");
        host.take(Update::Connection(Connection::NoHost("It's off.".into())));
        assert_eq!(now(&host), "isn't there, last seen 14:05 · 192.168.1.20");
        host.take(Update::Connection(Connection::NoHost(NOT_WELCOME.into())));
        assert_eq!(now(&host), "doesn't let you in · 192.168.1.20");
        let mut host = server(Rights::ViewOnly);
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        assert_eq!(now(&host), "is there, you can only watch · 192.168.1.20");
        let about = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "0.2.0", "process": 1,
            "signIn": { "state": "unknown" }, "trustedFolders": [],
            "running": { "name": "0.2.0-ci.7", "isRelease": true },
        });
        host.take(Update::About(serde_json::from_value(about).unwrap()));
        assert_eq!(
            now(&host),
            "is there, you can only watch · 192.168.1.20 · Sepulkit 0.2.0-ci.7"
        );
    }

    #[test]
    fn whoever_gets_in_says_who_has_let_them() {
        let now: Zoned = "2026-06-10T15:00:00+00:00[UTC]".parse().unwrap();
        let device: PairedDevice = serde_json::from_value(serde_json::json!({
            "id": "7yk3", "name": "phone", "rights": "viewOnly",
            "pairedAt": "2026-06-09T10:00:00Z", "pairedBy": "laptop",
            "lastSeen": "2026-06-10T14:05:00Z",
        }))
        .unwrap();
        assert_eq!(
            describe_guest(&device, &now),
            "only watches · last seen 14:05, let in by laptop"
        );
    }
}
