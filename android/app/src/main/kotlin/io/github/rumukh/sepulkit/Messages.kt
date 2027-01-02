@file:OptIn(ExperimentalSerializationApi::class)

package io.github.rumukh.sepulkit

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonClassDiscriminator

/*
 * What the two halves of the app tell each other. `message.rs` and `rows.rs` have the same types,
 * and say what everything means. A test reads the same examples as theirs.
 */

val json = Json {
    explicitNulls = false
    encodeDefaults = true
    // The two halves are always built together. So this is only for the users, if a test has missed
    // something.
    ignoreUnknownKeys = true
}

/** A session, and the device that it's on. */
@Serializable data class SessionKey(val host: String, val session: String)

/** What the user wants, or what Android says. */
@Serializable
@JsonClassDiscriminator("do")
sealed interface Order {
    @Serializable @SerialName("look") data class Look(val isVisible: Boolean) : Order

    @Serializable @SerialName("front") data class Front(val isInFront: Boolean) : Order

    @Serializable
    @SerialName("at")
    data class At(val rows: kotlin.collections.List<SessionKey>, val session: SessionKey?) : Order

    @Serializable @SerialName("touched") data object Touched : Order

    @Serializable @SerialName("listen") data class Listen(val always: Boolean) : Order

    @Serializable @SerialName("check") data object Check : Order

    @Serializable @SerialName("putAway") data class PutAway(val session: SessionKey) : Order

    @Serializable @SerialName("networkChanged") data object NetworkChanged : Order

    @Serializable @SerialName("pair") data class Pair(val address: String, val code: String) : Order

    @Serializable @SerialName("pairWith") data class PairWith(val invitation: String) : Order

    @Serializable @SerialName("forget") data class Forget(val host: String) : Order

    @Serializable
    @SerialName("rename")
    data class Rename(val host: String, val name: String) : Order

    @Serializable
    @SerialName("settle")
    data class Settle(val host: String, val way: HostWay) : Order

    @Serializable
    @SerialName("retitle")
    data class Retitle(val session: SessionKey, val title: String) : Order

    @Serializable
    @SerialName("archive")
    data class Archive(val session: SessionKey, val isArchived: Boolean) : Order

    /** The same for several sessions of a computer, except for those where something still goes on. */
    @Serializable
    @SerialName("archiveAll")
    data class ArchiveAll(
        val host: String,
        val sessions: kotlin.collections.List<String>,
        val isArchived: Boolean,
    ) : Order

    @Serializable
    @SerialName("markRead")
    data class MarkRead(val session: SessionKey, val isRead: Boolean) : Order

    @Serializable
    @SerialName("readAll")
    data class ReadAll(val host: String, val sessions: kotlin.collections.List<String>) : Order

    /**
     * The user wants this to happen to these sessions. If it's only one, it's also about everything below it.
     * [Show.Before] is the answer.
     */
    @Serializable
    @SerialName("ask")
    data class Ask(val fate: Fate, val sessions: kotlin.collections.List<SessionKey>) : Order

    /** They know what it means, and it happens now. */
    @Serializable
    @SerialName("decide")
    data class Decide(val fate: Fate, val sessions: kotlin.collections.List<SessionKey>) : Order

    /** If the user has only heard that this [isUnsent], nothing else goes. */
    @Serializable
    @SerialName("delete")
    data class Delete(val session: SessionKey, val isUnsent: Boolean) : Order

    /**
     * With [isArchive], it's what the user has put away, instead of everything else. [openRuns] are the keys
     * of the [Runs] of which they want to see each one, and [open] the sessions of which they want to see what's
     * below them. If they look for something, [hasMentions] says whether it's also about what was said in the
     * conversations. Of the parts in [full], they want to see everything: `titles`, and the keys of [Mentions].
     */
    @Serializable
    @SerialName("list")
    data class List(
        val search: String,
        val most: Int,
        val isArchive: Boolean,
        val openRuns: kotlin.collections.List<String>,
        val open: kotlin.collections.List<SessionKey>,
        val hasMentions: Boolean,
        val full: kotlin.collections.List<String>,
    ) : Order

    @Serializable
    @SerialName("lookInto")
    data class LookInto(val host: String, val folder: String?) : Order

    @Serializable
    @SerialName("workIn")
    data class WorkIn(val host: String, val folder: String, val session: SessionKey?) : Order

    /** With a [chat], it's another one of the same session, see [About.branch]. */
    @Serializable
    @SerialName("open")
    data class Open(val session: SessionKey, val folder: String?, val chat: String?) : Order

    /** The user wants to see this place of a conversation, so [Open] comes right after this. */
    @Serializable
    @SerialName("goTo")
    data class GoTo(val session: SessionKey, val spot: Spot) : Order

    @Serializable @SerialName("close") data class Close(val session: SessionKey) : Order

    @Serializable
    @SerialName("see")
    data class See(
        val session: SessionKey,
        val first: Int,
        val last: Int,
        val share: Float,
        val isEnd: Boolean,
        val isMoved: Boolean,
    ) : Order

    @Serializable
    @SerialName("toggle")
    data class Toggle(val session: SessionKey, val row: Int) : Order

    @Serializable
    @SerialName("tryAgain")
    data class TryAgain(val session: SessionKey, val row: Int) : Order

    /**
     * The user has pressed the button of a [row][Content.Undo] that takes something back, or puts it back again. If the
     * host has asked whether they want it all the same, [answer] is what they say.
     */
    @Serializable
    @SerialName("undo")
    data class Undo(val session: SessionKey, val row: Int, val answer: Boolean?) : Order

    /**
     * The user wants to have all of the code that starts with this row. If the row is the last one of a
     * turn, it's what the agent has said there.
     */
    @Serializable
    @SerialName("copy")
    data class Copy(val session: SessionKey, val row: Int) : Order

    @Serializable
    @SerialName("watch")
    data class Watch(
        val session: SessionKey,
        val question: Int,
        /** From the left and from the top. */
        val buttons: kotlin.collections.List<Float>?,
        val rows: kotlin.collections.List<Seen>,
        val isWatched: Boolean,
    ) : Order

    @Serializable
    @SerialName("answer")
    data class Answer(
        val session: SessionKey,
        val question: Int,
        val ticket: Int,
        val answer: io.github.rumukh.sepulkit.Answer,
    ) : Order

    /** The agent should ask the user again, although everything is allowed here. */
    @Serializable @SerialName("askAgain") data class AskAgain(val session: SessionKey) : Order

    @Serializable @SerialName("stop") data class Stop(val session: SessionKey) : Order

    @Serializable
    @SerialName("resume")
    data class Resume(val session: SessionKey, val turn: String) : Order

    @Serializable
    @SerialName("trust")
    data class Trust(val session: SessionKey, val isTrusted: Boolean) : Order

    @Serializable
    @SerialName("useModel")
    data class UseModel(val session: SessionKey, val choice: Choice) : Order

    @Serializable
    @SerialName("hideNote")
    data class HideNote(val session: SessionKey, val text: String) : Order

    @Serializable
    @SerialName("stopBackground")
    data class StopBackground(val session: SessionKey, val command: String?) : Order

    @Serializable
    @SerialName("showOutput")
    data class ShowOutput(val session: SessionKey, val command: String?) : Order

    @Serializable
    @SerialName("hideEnd")
    data class HideEnd(val session: SessionKey, val command: String) : Order

    @Serializable @SerialName("again") data class Again(val session: SessionKey) : Order

    @Serializable
    @SerialName("loadImage")
    data class LoadImage(val session: SessionKey, val image: String, val most: Int?) : Order

    @Serializable
    @SerialName("attach")
    data class Attach(
        val session: SessionKey,
        val file: String,
        val name: String?,
        val mediaType: String,
        val width: Int,
        val height: Int,
    ) : Order

    /** Any other file, such as a recording. */
    @Serializable
    @SerialName("attachFile")
    data class AttachFile(val session: SessionKey, val file: String, val name: String) : Order

    @Serializable
    @SerialName("detach")
    data class Detach(val session: SessionKey, val id: String) : Order

    @Serializable
    @SerialName("write")
    data class Write(val session: SessionKey, val text: String) : Order

    /** The user has written something for a session that doesn't exist any more, and it goes to this one. */
    @Serializable
    @SerialName("moveDraft")
    data class MoveDraft(val from: SessionKey, val to: SessionKey) : Order

    /** If the user hasn't said when, that's up to the computer. Mostly, it's [About.usual]. */
    @Serializable
    @SerialName("send")
    data class Send(val session: SessionKey, val text: String, val `when`: When? = null) : Order

    @Serializable
    @SerialName("takeBack")
    data class TakeBack(val session: SessionKey, val prompt: String) : Order

    @Serializable @SerialName("openPanel") data class OpenPanel(val panel: PanelKey) : Order

    @Serializable @SerialName("closePanel") data class ClosePanel(val panel: PanelKey) : Order

    @Serializable
    @SerialName("inPanel")
    data class InPanel(val panel: PanelKey, val what: Did) : Order

    @Serializable
    @SerialName("confirm")
    data class Confirm(val number: Long, val isYes: Boolean) : Order
}

/** What the user says to a question. */
@Serializable
enum class Answer {
    @SerialName("deny") Deny,
    @SerialName("allow") Allow,
    /** And everything else from now on, see [Scope]. */
    @SerialName("allowAll") AllowAll,
}

/** A panel of an extension, in one session. */
@Serializable
data class PanelKey(val session: SessionKey, val extension: String, val panel: String)

/** What the user does in a panel. */
@Serializable
@JsonClassDiscriminator("is")
sealed interface Did {
    @Serializable @SerialName("tap") data class Tap(val id: String) : Did

    @Serializable
    @SerialName("check")
    data class Check(val id: String, val isChecked: Boolean) : Did

    @Serializable @SerialName("choose") data class Choose(val id: String, val value: String) : Did

    /** A row of a list. */
    @Serializable @SerialName("select") data class Select(val list: String, val key: String) : Did

    /** On a cell of a board, or they've held it. */
    @Serializable
    @SerialName("cell")
    data class Cell(val board: String, val row: Int, val column: Int, val isLong: Boolean) : Did

    @Serializable @SerialName("key") data class Key(val key: String) : Did

    /** This is in a field now. The [number] is another one each time. */
    @Serializable
    @SerialName("write")
    data class Write(val id: String, val text: String, val number: Int) : Did

    @Serializable
    @SerialName("submit")
    data class Submit(val id: String, val text: String, val number: Int) : Did

    @Serializable @SerialName("refresh") data object Refresh : Did

    /** To the [PanelState.question] with this number. */
    @Serializable
    @SerialName("answer")
    data class Answer(val number: Long, val isYes: Boolean) : Did

    @Serializable @SerialName("hideProblem") data object HideProblem : Did

    /** These rows are on the screen. */
    @Serializable
    @SerialName("see")
    data class See(val first: Int, val last: Int, val isMoved: Boolean) : Did
}

@Serializable
enum class When {
    @SerialName("now") Now,
    @SerialName("later") Later,
}

@Serializable
data class Seen(
    val row: Int,
    val height: Float,
    val space: Float,
    val start: Float,
    val end: Float,
)

/** What's different now. */
@Serializable
@JsonClassDiscriminator("show")
sealed interface Show {
    @Serializable @SerialName("hosts") data class Hosts(val hosts: kotlin.collections.List<Host>) : Show

    /** Nothing that's from this device stays here, also not on the screen. */
    @Serializable @SerialName("forgotten") data class Forgotten(val host: String) : Show

    @Serializable
    @SerialName("pairing")
    data class Pairing(val state: io.github.rumukh.sepulkit.Pairing) : Show

    @Serializable @SerialName("list") data class List(val list: Sessions) : Show

    @Serializable
    @SerialName("before")
    data class Before(val before: io.github.rumukh.sepulkit.Before) : Show

    @Serializable
    @SerialName("models")
    data class Models(val host: String, val models: kotlin.collections.List<Model>) : Show

    @Serializable
    @SerialName("folders")
    data class Folders(val host: String, val folders: io.github.rumukh.sepulkit.Folders) : Show

    @Serializable
    @SerialName("begun")
    data class Begun(val session: SessionKey, val folder: String) : Show

    @Serializable
    @SerialName("talk")
    data class Talk(val session: SessionKey, val talk: About) : Show

    @Serializable
    @SerialName("rows")
    data class Rows(
        val session: SessionKey,
        val isNew: Boolean,
        val changes: kotlin.collections.List<Change>,
        val place: Place?,
        /** What the user has opened, or what has just been loaded for that. It should be on the screen. */
        val opened: Opened? = null,
    ) : Show

    @Serializable
    @SerialName("ready")
    data class Ready(
        val session: SessionKey,
        val question: Int,
        val ready: io.github.rumukh.sepulkit.Ready,
    ) : Show

    @Serializable
    @SerialName("draft")
    data class Draft(val session: SessionKey, val text: String) : Show

    @Serializable
    @SerialName("attached")
    data class Attached(
        val session: SessionKey,
        val all: kotlin.collections.List<io.github.rumukh.sepulkit.Attached>,
        val done: String?,
    ) : Show

    @Serializable
    @SerialName("returned")
    data class Returned(val session: SessionKey, val text: String) : Show

    @Serializable
    @SerialName("image")
    data class Image(val image: String, val most: Int?, val picture: Loaded) : Show

    @Serializable
    @SerialName("notice")
    data class Notice(val notice: io.github.rumukh.sepulkit.Notice) : Show

    @Serializable @SerialName("noticeOver") data class NoticeOver(val session: SessionKey) : Show

    /** What extensions of this device have for each of its sessions. */
    @Serializable
    @SerialName("extensions")
    data class Extensions(
        val host: String,
        val panels: kotlin.collections.List<PanelName>,
        val commands: kotlin.collections.List<CommandName>,
    ) : Show

    /** An extension says this after a command of the user. */
    @Serializable
    @SerialName("said")
    data class Said(val host: String, val extension: String, val text: String) : Show

    /** It wants to know something before it does what the user wants. */
    @Serializable
    @SerialName("asks")
    data class Asks(
        val host: String,
        val number: Long,
        val extension: String,
        val question: String,
    ) : Show

    @Serializable
    @SerialName("panel")
    data class Panel(val panel: PanelKey, val state: PanelState) : Show

    /** An agent has something for the user to look at. */
    @Serializable
    @SerialName("suggested")
    data class Suggested(val panel: PanelKey, val title: String) : Show

    @Serializable @SerialName("awake") data class Awake(val isNeeded: Boolean) : Show

    @Serializable @SerialName("checked") data object Checked : Show

    /** This is for the clipboard. */
    @Serializable @SerialName("copied") data class Copied(val text: String) : Show

    @Serializable @SerialName("problem") data class Problem(val text: String) : Show

    @Serializable @SerialName("notSaved") data class NotSaved(val problem: String?) : Show

    @Serializable @SerialName("crashed") data object Crashed : Show
}

@Serializable
data class PanelName(
    val extension: String,
    val panel: String,
    val title: String,
    val canRefresh: Boolean = false,
)

/** The user writes these into a prompt, with a `/` before the [name]. */
@Serializable data class CommandName(val name: String, val title: String)

/** What the user sees of a panel. */
@Serializable
data class PanelState(
    val title: String = "",
    /** Missing until the extension has drawn it for the first time. */
    val rows: List<Piece>? = null,
    val isLate: Boolean = false,
    /** Why there's nothing new to see. If it [isOld], what's there is from before that. */
    val problem: String? = null,
    val isOld: Boolean = false,
    /** Why the last thing that the user wanted didn't work. */
    val failed: String? = null,
    /** The extension wants to know something before it does what the user wants. */
    val question: Question? = null,
    val isRefreshing: Boolean = false,
    /** The extension wants to know which keys the user presses. */
    val hearsKeys: Boolean = false,
    /** What's in the fields, by their IDs. */
    val fields: Map<String, Field> = emptyMap(),
) {
    /** Each has another [number]. */
    @Serializable data class Question(val number: Long, val text: String)
}

/** Some rows of a panel. Those of long lists only come when somebody is about to see them. */
@Serializable
@JsonClassDiscriminator("are")
sealed interface Piece {
    @Serializable @SerialName("rows") data class Rows(val rows: List<Item>) : Piece

    @Serializable @SerialName("missing") data class Missing(val count: Int) : Piece
}

/** What a field shows. The user keeps what they've written if it's more than what's [seen]. */
@Serializable
data class Field(
    val text: String,
    val version: Int,
    /** The number of the last thing that they've written that this knows about. */
    val seen: Int,
    val isSelected: Boolean = false,
)

/** A picture that the user is about to send, or another file. Then there's no [picture] to see. */
@Serializable data class Attached(val id: String, val name: String?, val picture: String?)

@Serializable
@JsonClassDiscriminator("is")
sealed interface Loaded {
    @Serializable @SerialName("there") data class There(val file: String) : Loaded

    @Serializable @SerialName("failed") data class Failed(val problem: String) : Loaded
}

@Serializable
data class Host(
    val id: String,
    val name: String,
    val address: String?,
    val canChange: Boolean,
    val connection: Connection,
    val problem: String?,
    val seen: Long?,
    /** That's so long ago that nothing from there is kept here any more. */
    val isForgotten: Boolean,
    val version: String?,
    val alerts: Alerts,
    val need: Need? = null,
    /** Whether a session can go without a folder there. */
    val hasChats: Boolean = false,
)

/** What a device needs before agents can work there, or what it's busy with. */
@Serializable
data class Need(
    val title: String,
    val text: String,
    val isUrgent: Boolean,
    val code: String?,
    val page: Page?,
    val ways: List<WayOut>,
) {
    /** For the browser. The code has to be entered there. */
    @Serializable data class Page(val address: String, val name: String)

    @Serializable data class WayOut(val label: String, val way: HostWay)
}

/** What the user can do about a [Need]. */
@Serializable
@JsonClassDiscriminator("is")
sealed interface HostWay {
    @Serializable @SerialName("signIn") data class SignIn(val plainText: Boolean?) : HostWay

    @Serializable @SerialName("signOut") data object SignOut : HostWay

    @Serializable
    @SerialName("decide")
    data class Decide(val id: String, val decision: Decision) : HostWay

    /** What happens to the commands that keep Sepulkit there from changing to another version. */
    @Serializable
    enum class Decision {
        @SerialName("wait") Wait,
        @SerialName("interrupt") Interrupt,
        @SerialName("callOff") CallOff,
    }
}

/** Whether this phone hears when somebody is needed on a device. */
@Serializable
enum class Alerts {
    @SerialName("off") Off,
    @SerialName("looking") Looking,
    @SerialName("on") On,
    @SerialName("away") Away,
    @SerialName("lockedOut") LockedOut,
    @SerialName("tooOld") TooOld,
}

@Serializable
enum class Connection {
    @SerialName("connecting") Connecting,
    @SerialName("there") There,
    @SerialName("away") Away,
    @SerialName("lockedOut") LockedOut,
}

@Serializable
@JsonClassDiscriminator("is")
sealed interface Pairing {
    @Serializable @SerialName("trying") data object Trying : Pairing

    @Serializable @SerialName("done") data class Done(val host: String, val name: String) : Pairing

    @Serializable @SerialName("failed") data class Failed(val problem: String) : Pairing
}

/** What should happen to sessions. */
@Serializable
enum class Fate {
    @SerialName("delete") Delete,
    @SerialName("archive") Archive,
    @SerialName("takeBack") TakeBack,
}

/** What the user should know before something happens to sessions. */
@Serializable
data class Before(
    val fate: Fate,
    /** If the user has chosen only one, that's the first, and the others are below it. */
    val sessions: List<SessionKey>,
    val title: String,
    val text: String,
    val all: List<One> = emptyList(),
    /** What the button says for all of them. */
    val yes: String,
    /** They can also choose only the first one. */
    val canSpare: Boolean = false,
    /** Nobody has to ask this, because they can take all of it back. */
    val isHarmless: Boolean = false,
) {
    @Serializable
    data class One(
        val state: State,
        val title: String,
        /** How many of the others are above it. */
        val level: Int = 0,
        /** What still goes on there. */
        val note: String? = null,
    )
}

/** The list of sessions. */
@Serializable
data class Sessions(
    val sessions: List<Session> = emptyList(),
    val more: Int = 0,
    val archived: Int = 0,
    val isComing: Boolean = false,
    /** If the user looks for something: where somebody has said it. That comes below the sessions. */
    val mentions: List<Mentions> = emptyList(),
    /** Some computers can still find more. */
    val isLooking: Boolean = false,
    /** What's missing there, in sentences. */
    val gaps: List<String> = emptyList(),
)

/** A part of what was said about what the user looks for. */
@Serializable
data class Mentions(
    val title: String,
    val all: List<Mention>,
    /** How many more there are. Then [key] is for [Order.List]. */
    val more: Int,
    val key: String,
)

/** A prompt or a part of an answer that has the words, and the session that it's in. */
@Serializable
data class Mention(
    val session: SessionKey,
    val title: String,
    val project: String?,
    val place: String,
    val isThere: Boolean,
    val isArchived: Boolean,
    /** When somebody has said it. If [isOwn], that was the user. */
    val at: Long,
    val isOwn: Boolean,
    /** Its styles are only the places of the words. */
    val text: Rich,
    val spot: Spot,
)

/** A place that a search has found, for [Order.GoTo]. Its [chat] is for [Order.Open]. */
@Serializable
data class Spot(val chat: String?, val turn: String, val part: String?, val words: String)

@Serializable
data class Session(
    val key: SessionKey,
    val title: String,
    /** What the row says instead, because the titles next to it begin with the same words. */
    val short: String? = null,
    /** What the session is called whose agent has started this one, unless a row above says it. */
    val from: String? = null,
    /** How many rows it's below: the one of the session whose agent has started it, and so on. */
    val level: Int = 0,
    val below: Below? = null,
    val section: Section,
    val state: State,
    val project: String?,
    val place: String,
    val isThere: Boolean,
    val activity: String?,
    val unsent: Int = 0,
    val isRead: Boolean,
    val isArchived: Boolean,
    val background: InBackground = InBackground.Nothing,
    val changed: Long,
    val started: Long,
    val damage: String?,
    /** An automation has made it for one of its runs, and the user hasn't done anything in it. */
    val isRun: Boolean = false,
    /** What has come of that run. */
    val result: String? = null,
    /** This row stands for all of these. */
    val runs: Runs? = null,
    /** It's one of those that the row above stands for. */
    val inRuns: InRuns? = null,
)

/** What a session's agent has started, what their agents have started, and so on. */
@Serializable
data class Below(
    /** From top to bottom. */
    val all: List<String>,
    /** The one of those without a row that the user needs most, if they need any. */
    val state: State? = null,
    /** Their rows come next. */
    val isOpen: Boolean = false,
)

/**
 * Several runs of an automation. Their row looks like the one that the user needs most, and leads there. What
 * agents have started whose own sessions are gone shares a row in the same way.
 */
@Serializable
data class Runs(
    val key: String,
    /** Their sessions, the latest first. */
    val all: List<String>,
    /** In how many of them something is new. */
    val new: Int,
    /** In how many of them something still goes on in the background. Those don't go into the archive. */
    val goingOn: Int,
    val isOpen: Boolean,
    /** They aren't runs, but left over from deleted sessions. */
    val areLeftOver: Boolean = false,
    /** What's below them. */
    val below: List<String> = emptyList(),
)

/** What the row of a single run says, as the one above has the name of the automation. */
@Serializable
enum class InRuns {
    @SerialName("result") Result,
    /** Somebody has given it another title. */
    @SerialName("title") Title,
}

@Serializable
enum class Section {
    @SerialName("unsent") Unsent,
    @SerialName("needsYou") NeedsYou,
    @SerialName("working") Working,
    @SerialName("new") New,
    @SerialName("rest") Rest,
}

@Serializable
enum class State {
    @SerialName("draft") Draft,
    @SerialName("waits") Waits,
    @SerialName("asks") Asks,
    @SerialName("works") Works,
    @SerialName("failed") Failed,
    @SerialName("new") New,
    @SerialName("quiet") Quiet,
    @SerialName("damaged") Damaged,
}

/** What goes on in a session next to its agent. */
@Serializable
enum class InBackground {
    @SerialName("nothing") Nothing,
    @SerialName("runs") Runs,
    @SerialName("hasEnded") HasEnded,
}

/** Everything about a conversation, except for its rows. */
@Serializable
data class About(
    val title: String = "",
    val project: String? = null,
    /** It isn't about a project. */
    val isChat: Boolean = false,
    /** The folder isn't there any more. */
    val lacksFolder: Boolean = false,
    val place: String = "",
    val folder: String? = null,
    val isTrusted: Boolean? = null,
    /** Whether commands are locked in there as long as the user doesn't trust the folder. */
    val isLocked: Boolean = false,
    val allowsAll: AllowsAll = AllowsAll.No,
    val scope: Scope = Scope.Session,
    val isNew: Boolean = false,
    /** It isn't the conversation with the agent, but what a sub-agent has done, for example. This says so. */
    val branch: String? = null,
    val isArchived: Boolean = false,
    /** Its agent has started others. */
    val hasBelow: Boolean = false,
    val model: String? = null,
    val choice: Choice? = null,
    val price: String? = null,
    /** What's different with another model. */
    val moves: List<Move> = emptyList(),
    val turn: String? = null,
    val isAsking: Boolean = false,
    val isStopping: Boolean = false,
    /** When the agent gets a prompt that the user just sends. */
    val usual: When = When.Now,
    val isThere: Boolean = false,
    val onlyWatched: String? = null,
    val trouble: String? = null,
    val isGone: Boolean = false,
    val isComing: Boolean = false,
    /** What's there is from the last time: from then. */
    val since: Long? = null,
    val notes: List<Note> = emptyList(),
    val background: Strip? = null,
    val waiting: List<Waiting> = emptyList(),
)

/** Whether nothing asks the user before it happens. */
@Serializable
enum class AllowsAll {
    @SerialName("no") No,
    /** Only in this session, or wherever its [Scope] says. */
    @SerialName("here") Here,
    /** In all sessions of the computer, unless the user has said something else about one of them. */
    @SerialName("everywhere") Everywhere,
}

/** For what it counts if the user allows everything in a session, or takes that back. */
@Serializable
enum class Scope {
    @SerialName("session") Session,
    /** An automation has made this session. It has no other runs, or the next one asks again. */
    @SerialName("run") Run,
    /** The same, but it's for all runs of that automation, now and later. */
    @SerialName("allRuns") AllRuns,
}

@Serializable data class Note(val text: String, val isObstacle: Boolean, val way: Way)

/** What the user can do about a [Note]. */
@Serializable
enum class Way {
    @SerialName("none") None,
    @SerialName("trust") Trust,
    @SerialName("model") Model,
    @SerialName("folder") Folder,
    @SerialName("again") Again,
    @SerialName("hide") Hide,
}

/** What goes on next to the agent. */
@Serializable
data class Strip(
    val head: String?,
    val canFold: Boolean,
    val canStopAll: Boolean,
    val commands: List<Command>,
)

@Serializable
data class Command(
    val id: String,
    val line: String,
    val about: String,
    val since: Long?,
    val isRunning: Boolean,
    val isStopping: Boolean,
    val output: String?,
)

@Serializable
data class Model(
    val id: String,
    val name: String,
    val size: String,
    val levels: List<String>,
    val contexts: List<Context>,
    /** What its tokens cost, if the user gets a bill for that. */
    val price: String? = null,
    /** Whose it is. Without it, that's GitHub Copilot. */
    val source: String? = null,
) {
    @Serializable
    data class Context(
        val tier: String,
        val label: String,
        val about: String,
        val isDefault: Boolean,
    )
}

/** What the user should know before a conversation goes on with another model that's from this [source]. */
@Serializable data class Move(val source: String?, val about: String)

@Serializable data class Choice(val model: String, val level: String?, val context: String?)

/** Folders to choose from. */
@Serializable
@JsonClassDiscriminator("are")
sealed interface Folders {
    @Serializable @SerialName("recent") data class Recent(val folders: List<Folder>) : Folders

    @Serializable
    @SerialName("inside")
    data class Inside(
        val folder: Folder,
        val canWork: Boolean,
        val above: String?,
        val folders: List<Folder>,
        val isComing: Boolean,
        val problem: String?,
    ) : Folders
}

@Serializable data class Folder(val path: String, val name: String, val shown: String)

@Serializable
data class Waiting(
    val id: String,
    val line: String,
    val pictures: Int = 0,
    /** What it waits for, or why it's still on this phone. */
    val note: String,
)

@Serializable data class Change(val at: Int, val remove: Int, val rows: List<Item>)

/** If it [isFound], the user has looked for something, and should see it with what's around it. */
@Serializable data class Place(val row: Int, val share: Float, val isFound: Boolean = false)

/** A row that's open, and the last one of those that are only there because of that. */
@Serializable data class Opened(val row: Int, val last: Int)

@Serializable
@JsonClassDiscriminator("is")
sealed interface Ready {
    @Serializable @SerialName("unseen") data object Unseen : Ready

    @Serializable @SerialName("soon") data object Soon : Ready

    @Serializable @SerialName("now") data class Now(val ticket: Int) : Ready
}

@Serializable
data class Notice(
    val session: SessionKey,
    val kind: NoticeKind,
    val title: String,
    val place: String,
    val text: String,
    val at: Long,
    val rings: Boolean,
)

@Serializable
enum class NoticeKind {
    @SerialName("asks") Asks,
    @SerialName("failed") Failed,
    @SerialName("done") Done,
}

/** A row of a conversation. */
@Serializable
data class Item(
    val id: Int,
    val gap: Int,
    val level: Int = 0,
    val isAsked: Boolean = false,
    /**
     * An extension has drawn it, together with rows around it, and whether it's the last one of these.
     * Nobody should take that for something that Sepulkit says.
     */
    val drawn: Boolean? = null,
    val content: Content,
)

/** Text with its looks: three numbers for each part, see [Looks]. */
@Serializable
class Rich(
    val text: String = "",
    val styles: IntArray = IntArray(0),
    val links: List<Link> = emptyList(),
) {
    override fun equals(other: Any?) =
        this === other ||
            other is Rich &&
                text == other.text &&
                styles.contentEquals(other.styles) &&
                links == other.links

    override fun hashCode() = text.hashCode()
}

@Serializable
data class Link(
    val start: Int,
    val end: Int,
    /** For the browser. Without it, it leads to a file on the computer. */
    val address: String? = null,
    /** Where it leads, for the user. */
    val label: String,
    /** The address only works on the computer itself. */
    val isOnlyThere: Boolean = false,
)

/** The lowest eight bits of a style. The others are what it is in a programming language. */
object Looks {
    const val BOLD = 1
    const val ITALIC = 2
    const val STRUCK = 4
    const val CODE = 8
    const val LINK = 16
    const val ADDED = 32
    const val QUOTED = 64
    const val QUIET = 128

    /** What the user has looked for. It's where the languages are, and none has so many kinds. */
    const val FOUND = 0xff00
}

@Serializable
@JsonClassDiscriminator("is")
sealed interface Content {
    @Serializable @SerialName("older") data class Older(val problem: String?) : Content

    @Serializable
    @SerialName("prompt")
    data class Prompt(
        val text: Rich,
        val author: String?,
        val at: Long?,
        val isFirst: Boolean,
        val isLast: Boolean,
        val isCode: Boolean,
        val images: List<Image>,
        val attachments: List<String>,
        val fold: String?,
    ) : Content

    @Serializable
    @SerialName("text")
    data class Text(
        val text: Rich,
        val heading: Int,
        val isThought: Boolean,
        val nest: Nested,
        val images: List<Image> = emptyList(),
    ) : Content

    @Serializable
    @SerialName("code")
    data class Code(
        val text: Rich,
        val info: String,
        val isFirst: Boolean,
        val isLast: Boolean,
        val nest: Nested,
    ) : Content

    @Serializable
    @SerialName("table")
    data class Table(
        val columns: List<TableColumn>,
        val rows: List<List<Rich>>,
        val hasHead: Boolean,
        val nest: Nested,
        val images: List<Image> = emptyList(),
    ) : Content

    @Serializable @SerialName("rule") data class Rule(val nest: Nested) : Content

    @Serializable
    @SerialName("line")
    data class Line(
        val what: Doing,
        val title: Rich,
        val code: Int?,
        /** If there's no room for all of the title, it loses its beginning. */
        val keepsEnd: Boolean = false,
        val note: String,
        /** Nobody may miss what it says, so all of its words have to be there, except for code. */
        val keepsWords: Boolean = false,
        val took: Long?,
        val since: Long?,
        val isOpen: Boolean?,
    ) : Content

    @Serializable @SerialName("caption") data class Caption(val text: Rich) : Content

    @Serializable
    @SerialName("images")
    data class Images(val images: List<Image>, val isStrip: Boolean) : Content

    @Serializable
    @SerialName("box")
    data class Box(
        val text: Rich,
        val isCommand: Boolean,
        val isFirst: Boolean,
        val isLast: Boolean,
    ) : Content

    @Serializable
    @SerialName("diff")
    data class Diff(
        val text: Rich,
        val lines: List<DiffLine>,
        val isFirst: Boolean,
        val isLast: Boolean,
        /** Somebody has taken it back. */
        val isUndone: Boolean = false,
    ) : Content

    /**
     * Takes back something that the agent has changed, or puts it back again. If it has an [edge], it's the upper one
     * of a change, in the same box. Otherwise, it's about the whole file.
     */
    @Serializable
    @SerialName("undo")
    data class Undo(
        val edge: Edge?,
        /** What's taken back, or what the host has said about that. */
        val done: Rich?,
        /** What the button says, and what it's called for people who can't see what's around it. */
        val button: String?,
        val name: String?,
        val isUnderWay: Boolean,
        /** Why nothing has happened. If it [asks], the user can want it all the same. */
        val problem: Rich?,
        val asks: Boolean,
    ) : Content {
        /** If the box [begins here, too][isFirst], and if the file [has more lines][hasGap] before this one. */
        @Serializable data class Edge(val isFirst: Boolean, val hasGap: Boolean)
    }

    @Serializable @SerialName("fold") data class Fold(val text: String) : Content

    @Serializable
    @SerialName("toggle")
    data class Toggle(val text: String, val isOpen: Boolean) : Content

    @Serializable @SerialName("remark") data class Remark(val text: Rich, val sign: Sign) : Content

    /** If it stands for a block of code, [showsCode] says whether the user sees the code instead. */
    @Serializable
    @SerialName("extension")
    data class Extension(val name: String, val showsCode: Boolean? = null) : Content

    /** Something that an extension has drawn. */
    @Serializable @SerialName("view") data class View(val root: Node) : Content

    @Serializable
    @SerialName("question")
    data class Question(val title: String, val device: String?, val reason: Rich) : Content

    @Serializable
    @SerialName("choice")
    data class Choice(
        val device: String?,
        val isViewOnly: Boolean,
        /** Besides yes and no, there's a yes to everything from now on, and this is for what it counts. */
        val offersAll: Scope?,
        val known: Known,
        val answer: Boolean?,
        val problem: String?,
    ) : Content

    @Serializable
    @SerialName("failure")
    data class Failure(
        val turn: String,
        val text: Rich,
        val way: Forward,
        val isResuming: Boolean,
        val problem: String?,
    ) : Content

    @Serializable @SerialName("footer") data class Footer(val end: End, val parts: List<String>) : Content

    @Serializable
    @SerialName("working")
    data class Working(
        val activity: String?,
        val since: Long?,
        val asks: Boolean,
        val isViewOnly: Boolean,
        val isStopping: Boolean,
        val problem: String?,
    ) : Content
}

/** The images in a row. */
fun Content.images(): List<Image> =
    when (this) {
        is Content.Images -> images
        is Content.Prompt -> images
        is Content.Table -> images
        is Content.Text -> images
        else -> emptyList()
    }

/**
 * An image in a conversation. Its [size] is the width and the height, if somebody has said it. If it
 * [isMissing], it's gone for good.
 */
@Serializable
data class Image(
    val id: String,
    val name: String,
    val size: List<Int>? = null,
    val isMissing: Boolean = false,
)

@Serializable
data class Nested(
    val inside: String = "",
    val shared: Int = 0,
    val markers: List<String> = emptyList(),
)

@Serializable data class TableColumn(val side: Int, val least: Float, val most: Float)

@Serializable
@JsonClassDiscriminator("is")
sealed interface Doing {
    @Serializable @SerialName("thought") data class Thought(val isOver: Boolean) : Doing

    @Serializable
    @SerialName("group")
    data class Group(val isLive: Boolean, val hasProblem: Boolean) : Doing

    @Serializable @SerialName("call") data class Call(val tool: Tool, val status: Status) : Doing
}

@Serializable
enum class Tool {
    @SerialName("command") Command,
    @SerialName("edit") Edit,
    @SerialName("read") Read,
    @SerialName("other") Other,
}

@Serializable
enum class Status {
    @SerialName("active") Active,
    @SerialName("asks") Asks,
    @SerialName("done") Done,
    @SerialName("failed") Failed,
    @SerialName("unclear") Unclear,
    @SerialName("over") Over,
}

@Serializable
data class DiffLine(
    val sign: Char,
    val goesOn: Boolean = false,
    val number: Int? = null,
    val start: Int,
    val end: Int,
    val changed: List<Int>? = null,
)

@Serializable
enum class Sign {
    @SerialName("info") Info,
    @SerialName("warning") Warning,
    @SerialName("want") Want,
    @SerialName("change") Change,
    @SerialName("quote") Quote,
}

@Serializable
enum class Known {
    @SerialName("all") All,
    @SerialName("coming") Coming,
    @SerialName("failed") Failed,
    @SerialName("hidden") Hidden,
}

@Serializable
enum class Forward {
    @SerialName("over") Over,
    @SerialName("prompt") Prompt,
    @SerialName("elsewhere") Elsewhere,
    @SerialName("resume") Resume,
    @SerialName("signIn") SignIn,
}

@Serializable
enum class End {
    @SerialName("done") Done,
    @SerialName("stopped") Stopped,
    @SerialName("failed") Failed,
    @SerialName("steered") Steered,
    @SerialName("unfinished") Unfinished,
}

/** What extensions draw. `parts.rs` says what each of these means. */
@Serializable
@JsonClassDiscriminator("is")
sealed interface Node {
    @Serializable
    @SerialName("column")
    data class Column(val gap: Int, val children: List<Node>) : Node

    @Serializable @SerialName("row") data class Row(val gap: Int, val children: List<Node>) : Node

    /** Takes the rest of a row. */
    @Serializable @SerialName("spacer") data object Spacer : Node

    @Serializable
    @SerialName("text")
    data class Text(val text: Rich, val tone: Tone, val style: Style) : Node

    /** A part of a text in Markdown. */
    @Serializable @SerialName("block") data class Block(val gap: Int, val block: Content) : Node

    @Serializable @SerialName("code") data class Code(val text: Rich) : Node

    @Serializable
    @SerialName("diff")
    data class Diff(val text: Rich, val lines: List<DiffLine>) : Node

    @Serializable @SerialName("picture") data class Picture(val image: Image) : Node

    @Serializable
    @SerialName("drawing")
    data class Drawing(
        val width: Float,
        val height: Float,
        val label: String,
        val shapes: List<Shape>,
    ) : Node

    /** Equal cells in rows and columns. */
    @Serializable
    @SerialName("board")
    data class Board(
        val id: String,
        val label: String,
        val rows: Int,
        val columns: Int,
        val kinds: List<Cell>,
        /** The kind of each cell, row by row. */
        val cells: List<Int>,
        val lines: Lines,
        val groups: List<Int>? = null,
        val rowLabels: List<String> = emptyList(),
        val columnLabels: List<String> = emptyList(),
        val height: Float,
        val cursor: List<Int>? = null,
        val canTap: Boolean = false,
        val canHold: Boolean = false,
    ) : Node

    @Serializable
    @SerialName("button")
    data class Button(
        val id: String,
        val label: String,
        val tone: Tone,
        val isDisabled: Boolean,
        val isBusy: Boolean,
    ) : Node

    @Serializable
    @SerialName("checkbox")
    data class Checkbox(
        val id: String,
        val label: String,
        val isChecked: Boolean,
        val isDisabled: Boolean,
    ) : Node

    @Serializable
    @SerialName("select")
    data class Select(
        val id: String,
        val label: String,
        val value: String,
        val choices: List<Choice>,
        val isDisabled: Boolean,
    ) : Node {
        @Serializable data class Choice(val value: String, val label: String)
    }

    /** What's in it is in [PanelState.fields]. */
    @Serializable
    @SerialName("input")
    data class Input(
        val id: String,
        val label: String,
        val placeholder: String?,
        val hasLines: Boolean,
        val isDisabled: Boolean,
    ) : Node

    /** A row of a table. */
    @Serializable
    @SerialName("cells")
    data class Cells(
        val columns: List<TableColumn>,
        val cells: List<Node?>,
        val isHead: Boolean,
    ) : Node

    /** A row of a list that the user can choose. */
    @Serializable
    @SerialName("entry")
    data class Entry(val list: String, val key: String, val inside: Node) : Node

    /** The extension is still at it. */
    @Serializable @SerialName("missing") data object Missing : Node
}

@Serializable
enum class Tone {
    @SerialName("normal") Normal,
    @SerialName("muted") Muted,
    @SerialName("accent") Accent,
    @SerialName("good") Good,
    @SerialName("warning") Warning,
    @SerialName("bad") Bad,
}

@Serializable
enum class Style {
    @SerialName("body") Body,
    @SerialName("heading") Heading,
    @SerialName("small") Small,
    @SerialName("code") Code,
}

/** What's between the cells of a board. */
@Serializable
enum class Lines {
    @SerialName("thin") Thin,
    @SerialName("none") None,
    @SerialName("gaps") Gaps,
}

/** What cells of a board look like. Its colours are as those of a [Shape]. */
@Serializable
data class Cell(
    val text: String = "",
    val isBold: Boolean = false,
    val color: String? = null,
    val fill: String? = null,
    /** How much of the fill there is, from 0 to 1. */
    val strength: Float = 0f,
    /** Up to nine small ones, three in a row. */
    val notes: List<String> = emptyList(),
    val corner: String = "",
    /** What a tap says about it. */
    val title: String = "",
)

/** A colour is the name of a [Tone], or red, green, blue and how much of it, such as `#ff8800ff`. */
@Serializable
data class Shape(
    val form: Form,
    val fill: String? = null,
    val stroke: String? = null,
    val strokeWidth: Float,
)

@Serializable
@JsonClassDiscriminator("is")
sealed interface Form {
    @Serializable
    @SerialName("rectangle")
    data class Rectangle(
        val x: Float,
        val y: Float,
        val width: Float,
        val height: Float,
        val radius: Float,
    ) : Form

    @Serializable
    @SerialName("circle")
    data class Circle(val x: Float, val y: Float, val radius: Float) : Form

    /** Two numbers for each of its points. */
    @Serializable
    @SerialName("line")
    data class Line(val points: List<Float>, val isClosed: Boolean) : Form

    /** [y] is the line on which the letters stand. */
    @Serializable
    @SerialName("text")
    data class Text(
        val x: Float,
        val y: Float,
        val text: String,
        val size: Float,
        /** 0 if it starts at [x], 1 if that's its middle, and 2 if it ends there. */
        val side: Int,
    ) : Form
}
