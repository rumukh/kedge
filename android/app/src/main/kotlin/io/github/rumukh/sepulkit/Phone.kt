package io.github.rumukh.sepulkit

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.insert
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * Something that's said for a moment, wherever the user is. Mostly, it's what didn't work. With a
 * [label], they can do something about it.
 */
class Word(val text: String, val label: String? = null, val act: () -> Unit = {})

/**
 * Everything that the screens show. Rust decides about it, and this only remembers what it has said
 * last. All of it belongs to the main thread.
 */
@Stable
class Phone(private val send: (Order) -> Unit, val pictures: Pictures = Pictures(send)) {
    /** The devices that this phone knows. Null as long as nobody has said it. */
    var hosts: List<Host>? by mutableStateOf(null)
        private set

    var sessions: Sessions? by mutableStateOf(null)
        private set

    /** What each device has, by the ID of the device. */
    val models = mutableStateMapOf<String, List<Model>>()

    /** The folders to choose from, and the device that they're on. */
    var folders: Show.Folders? by mutableStateOf(null)

    /** What the user should know before something happens to sessions. Whoever asks them takes it away. */
    var before: Before? by mutableStateOf(null)

    /** A new session that's just been made. Whoever goes there takes it away. */
    var begun: Show.Begun? by mutableStateOf(null)

    var pairing: Pairing? by mutableStateOf(null)

    /** Why the app can't do anything at all. */
    var problem: String? by mutableStateOf(null)

    /** Why nothing that the user writes gets to the disk at the moment. */
    var notSaved: String? by mutableStateOf(null)
        private set

    /** What the user should hear, one after the other. */
    val words = mutableStateListOf<Word>()

    /** What extensions have for the sessions of each device, by the ID of the device. */
    val extensions = mutableStateMapOf<String, Show.Extensions>()

    /** The user wants to paste this somewhere else. */
    var copied: String? by mutableStateOf(null)

    /** What extensions have said that's too long for a [Word], one after the other. */
    val said = mutableStateListOf<Show.Said>()

    /** What extensions want to know before they do something, one after the other. */
    val asks = mutableStateListOf<Show.Asks>()

    /** What an agent has made for the user to look at. Whoever says so takes it away. */
    var suggested: Show.Suggested? by mutableStateOf(null)

    /** Nothing from these devices stays on the screen. Whoever has made sure of that takes them away. */
    val forgotten = mutableStateListOf<String>()

    /** The last one that was looked at is at the end. */
    private val conversations = LinkedHashMap<SessionKey, Conversation>()

    /** How many screens show a conversation. While one comes and another one goes, that's two. */
    private val screens = HashMap<SessionKey, Int>()

    /** Those on the screen. While one comes and another one goes, that's two. */
    private val opened = HashMap<PanelKey, Panel>()

    fun order(order: Order) = send(order)

    /** Once is enough. But if they can do something about it, that's about what they've done last. */
    fun say(word: Word) {
        val same = words.indexOfFirst { it.text == word.text }
        if (same < 0) words += word else if (word.label != null) words[same] = word
    }

    /** The user has read this question. By now, there can be others. */
    fun answer(question: Show.Asks, isYes: Boolean) {
        if (asks.remove(question)) send(Order.Confirm(question.number, isYes))
    }

    private fun isShort(text: String) = text.length <= 160 && text.count { it == '\n' } < 3

    /** It's empty until Rust has said something about it. */
    fun conversation(session: SessionKey): Conversation =
        conversations.getOrPut(session) { Conversation(session, pictures, send) }

    /**
     * The user looks at it now. If it's new and still empty, only its [folder] says what it is. With a [chat],
     * it's another one of the same session.
     */
    fun open(session: SessionKey, folder: String? = null, chat: String? = null): Conversation {
        val conversation = conversations.remove(session) ?: Conversation(session, pictures, send)
        conversation.changeTo(chat)
        conversations[session] = conversation
        screens[session] = (screens[session] ?: 0) + 1
        val others = conversations.values.filter { it.key !in screens }
        others.dropLast(KEPT).forEach { conversations.remove(it.key) }
        send(Order.Open(session, folder, chat))
        return conversation
    }

    /** One screen doesn't show it any more. If another one does, news still have to get there. */
    fun close(session: SessionKey) {
        conversations[session]?.save()
        val others = (screens.remove(session) ?: 1) - 1
        if (others > 0) screens[session] = others else send(Order.Close(session))
    }

    /** Nothing from there stays here. What the user has written there isn't from there. */
    private fun forget(host: String) {
        for (conversation in conversations.values.filter { it.key.host == host }) {
            conversation.save()
            // A screen can still show it for a moment.
            conversation.clear()
            if (conversation.key !in screens) conversations.remove(conversation.key)
        }
        opened.values.filter { it.key.session.host == host }.forEach(Panel::clear)
        said.removeAll { it.host == host }
        asks.removeAll { it.host == host }
        pictures.forget()
        extensions.remove(host)
        folders = folders?.takeIf { it.host != host }
        forgotten += host
    }

    /** If somebody goes there once more, they see what the other half has left of it. */
    fun delete(session: SessionKey, isUnsent: Boolean) {
        if (session !in screens) conversations.remove(session)
        send(Order.Delete(session, isUnsent))
    }

    /** The user wants this. If it's only one session, it's also about everything below it. */
    fun ask(fate: Fate, sessions: List<SessionKey>) = send(Order.Ask(fate, sessions))

    /** They know what it means. What they can take back, they can take back for a while. */
    fun decide(before: Before, onlyFirst: Boolean) {
        val sessions = if (onlyFirst) before.sessions.take(1) else before.sessions
        if (before.fate == Fate.Delete) {
            sessions.filter { it !in screens }.forEach(conversations::remove)
        }
        send(Order.Decide(before.fate, sessions))
        if (before.fate == Fate.Archive) {
            val what = if (sessions.size == 1) "1 session is" else "${sessions.size} sessions are"
            say(Word("$what in the archive.", "Undo") { send(Order.Decide(Fate.TakeBack, sessions)) })
        }
    }

    /** What the user has written for a session that doesn't exist any more goes to another one. */
    fun moveDraft(from: SessionKey, to: SessionKey) {
        conversations.remove(from)
        send(Order.MoveDraft(from, to))
    }

    fun panel(key: PanelKey) = Panel(key, pictures, send)

    /** The user looks at it from now on. */
    fun open(panel: Panel) {
        opened[panel.key] = panel
        send(Order.OpenPanel(panel.key))
    }

    fun close(panel: Panel) {
        // It can be there again already.
        if (opened[panel.key] === panel) {
            opened.remove(panel.key)
            send(Order.ClosePanel(panel.key))
        }
    }

    /** Android can end the app at any time after this. */
    fun save() = conversations.values.forEach(Conversation::save)

    fun take(show: Show) {
        when (show) {
            is Show.Hosts -> hosts = show.hosts
            is Show.Forgotten -> forget(show.host)
            is Show.Pairing -> pairing = show.state
            is Show.List -> sessions = show.list
            is Show.Before -> before = show.before
            is Show.Models -> models[show.host] = show.models
            is Show.Folders -> folders = show
            is Show.Begun -> begun = show
            is Show.Talk -> conversation(show.session).about = show.talk
            is Show.Rows -> conversation(show.session).take(show)
            is Show.Ready -> conversation(show.session).ready[show.question] = show.ready
            is Show.Draft -> conversation(show.session).start(show.text)
            is Show.Attached -> conversation(show.session).take(show)
            is Show.Image -> pictures.take(show)
            is Show.Returned -> conversations[show.session]?.takeBack(show.text)
            is Show.Extensions -> extensions[show.host] = show
            // Nobody should take it for something that Sepulkit says.
            is Show.Said ->
                if (isShort(show.text)) say(Word("${show.extension}: ${show.text}")) else said += show
            is Show.Asks -> asks += show
            is Show.Panel -> opened[show.panel]?.take(show.state)
            // Whoever comes there later sees it in the conversation.
            is Show.Suggested ->
                if (show.panel.session in screens) suggested = show
            is Show.Copied -> copied = show.text
            is Show.Problem -> say(Word(show.text))
            is Show.NotSaved -> notSaved = show.problem
            // These are for the background, see there.
            is Show.Notice,
            is Show.NoticeOver,
            is Show.Awake,
            Show.Checked -> {}
            // It's a bug, and without its other half, the app is only a picture. So it ends in the
            // way in which Android knows what to do.
            Show.Crashed -> error("the other half of the app has crashed")
        }
    }

    private companion object {
        /** So many conversations are there at once when the user goes back to them. */
        const val KEPT = 3
    }
}

/** What a screen knows about a conversation. */
@Stable
class Conversation(
    val key: SessionKey,
    val pictures: Pictures,
    private val send: (Order) -> Unit,
) {
    /** All of this is from this chat of the session. Null is the conversation with the agent. */
    private var chat: String? = null

    /** Null until Rust has said something about it. */
    var about: About? by mutableStateOf(null)

    val rows = mutableStateListOf<Item>()

    /** Whether the questions can be answered, by the row with their buttons. */
    val ready = mutableStateMapOf<Int, Ready>()

    /**
     * How much of such a row, from its end, isn't about the question itself, in pixels. Nobody has to see
     * that before they answer.
     */
    val apart = mutableStateMapOf<Int, Int>()

    /** Another one each time that a row of a question says something else. Then somebody has to see it again. */
    var version by mutableIntStateOf(0)
        private set

    /** What's on the screen. */
    val list = LazyListState()

    /** Whether the view goes along with what's new at the end. */
    var follows by mutableStateOf(true)

    /** Where the user was the last time. The view has to go there before it shows anything. */
    var place: Place? by mutableStateOf(null)

    /** The next change is what the user wants to see. */
    private var staysHere = false

    /**
     * The row with the button that the user has tapped last, if that also changes what's above it. It stays below the
     * finger until they go somewhere else.
     */
    private var tapped: Int? = null

    /** Whether the user has gone somewhere else since Rust has heard where they are. */
    var hasMoved = false
        set(value) {
            field = value
            if (value) tapped = null
        }

    /** What the user is writing. */
    val draft = TextFieldState()

    /** Whether [draft] is what was there the last time. Before that, nobody can write. */
    var hasDraft by mutableStateOf(false)
        private set

    private var saved = ""

    /** What belongs to the end of [draft] as soon as that's there. */
    private var added = ""

    /** The pictures and files that belong to [draft]. */
    var attached: List<Attached> by mutableStateOf(emptyList())
        private set

    /** The files of those that aren't ready yet. Until they are, nobody can send the prompt. */
    val coming = mutableStateListOf<String>()

    /** What the user looks at in full size. */
    var viewed: Viewed? by mutableStateOf(null)

    /** Nothing of what was said here stays. */
    fun clear() {
        rows.clear()
        ready.clear()
        apart.clear()
        about = null
        viewed = null
    }

    /** Nobody should take one chat for the other, not even for a moment. */
    fun changeTo(chat: String?) {
        if (this.chat != chat) clear()
        this.chat = chat
    }

    /** The user has written this the last time. */
    fun start(text: String) {
        if (!hasDraft) {
            saved = text
            draft.setTextAndPlaceCursorAtEnd(text)
            hasDraft = true
            if (added.isNotEmpty()) add(added)
            added = ""
        }
    }

    /** Adds something to the end of what the user is writing. */
    fun add(text: String) {
        if (!hasDraft) {
            added = if (added.isEmpty()) text else "$added\n\n$text"
            return
        }
        val old = draft.text.trimEnd()
        draft.setTextAndPlaceCursorAtEnd(if (old.isEmpty()) text else "$old\n\n$text")
        save()
    }

    /** The host didn't want this, so the user has it again. */
    fun takeBack(text: String) {
        if (hasDraft) {
            draft.edit { insert(0, if (length == 0) text else "$text\n\n") }
            save()
        }
    }

    /** The user has chosen this instead of writing it, and may add something. */
    fun begin(command: CommandName) {
        if (hasDraft) draft.setTextAndPlaceCursorAtEnd("/${command.name} ${draft.text.trimStart()}")
    }

    /** The user doesn't want to send this prompt any more. */
    fun takeBack(prompt: Waiting) = send(Order.TakeBack(key, prompt.id))

    /** Saves the draft, if it's another one than the last time. */
    fun save() {
        val text = draft.text.toString()
        if (hasDraft && text != saved) {
            saved = text
            send(Order.Write(key, text))
        }
    }

    fun isComing(file: String) {
        coming += file
    }

    fun isNotComing(file: String) {
        coming -= file
    }

    fun take(show: Show.Attached) {
        attached = show.all
        show.done?.let(::isNotComing)
    }

    fun detach(attached: Attached) = send(Order.Detach(key, attached.id))

    /** Whether there's nothing to send. */
    val isEmpty: Boolean
        get() = draft.text.isBlank() && attached.isEmpty() && coming.isEmpty()

    /** Sends what the user has written. If they haven't said when, that's up to the computer. */
    fun sendDraft(`when`: When? = null) {
        if (isEmpty || coming.isNotEmpty()) return
        val text = draft.text.toString()
        // Rust takes all of it at once: what's sent isn't a draft any more.
        saved = ""
        draft.setTextAndPlaceCursorAtEnd("")
        attached = emptyList()
        follows = true
        hasMoved = true
        send(Order.Send(key, text, `when`))
    }

    fun take(show: Show.Rows) {
        if (show.isNew) {
            rows.clear()
            ready.clear()
            place = show.place
            follows = show.place == null
        } else if (show.place != null) {
            place = show.place
            follows = false
        }
        val tapped = list.layoutInfo.visibleItemsInfo.find { it.key == tapped }
        if (tapped != null) follows = false
        val isAtEnd = follows || !list.canScrollForward
        for (change in show.changes) {
            rows.removeRange(change.at, change.at + change.remove)
            rows.addAll(change.at, change.rows)
            if (change.rows.any { it.isAsked }) version++
        }
        val isOpened = show.opened?.let(::bringUp) ?: false
        val at = if (tapped == null) -1 else rows.indexOfFirst { it.id == tapped.key }
        if (tapped != null && at >= 0) {
            if (!list.isScrollInProgress) list.requestScrollToItem(at, -tapped.offset)
        } else if (isAtEnd && !staysHere && !isOpened) {
            goToEnd()
        }
        staysHere = false
    }

    /**
     * What the user has opened doesn't stay below the screen. Their row only moves if less than half of what
     * they should see is there. Otherwise, it stays below the finger, so that another tap closes it. Returns
     * whether that row is on the screen. If it isn't, they've gone on in the meantime.
     */
    private fun bringUp(opened: Opened): Boolean {
        val view = list.layoutInfo
        val row = view.visibleItemsInfo.find { it.key == opened.row } ?: return false
        follows = false
        val first = rows.indexOfFirst { it.id == opened.row }
        val last = rows.indexOfFirst { it.id == opened.last }
        val end = view.viewportEndOffset - view.afterContentPadding
        // Nobody knows yet how high the new rows are. Most are at least as high as this one.
        val inside = minOf(end / 2, (last - first) * row.size)
        val isEnough = end - row.offset - row.size >= inside / 2
        if (!isEnough && !list.isScrollInProgress) {
            list.requestScrollToItem(first, (row.size + inside - end).coerceAtMost(0))
        }
        return true
    }

    /** Opens or closes what a row stands for. Whoever does that wants to see it, and not the end. */
    fun toggle(row: Int) {
        staysHere = true
        follows = false
        // Whatever it was, it was before this.
        hasMoved = false
        send(Order.Toggle(key, row))
    }

    fun tryAgain(row: Int) = send(Order.TryAgain(key, row))

    /** Takes back what this row is about, or puts it back again. The [answer] is for a question of the host. */
    fun undo(row: Item, answer: Boolean? = null) {
        // While the phone asked for a fingerprint, somebody else may have done it. Then the button says something else.
        if (row !in rows) return
        tapped = row.id
        send(Order.Undo(key, row.id, answer))
    }

    fun copy(row: Int) = send(Order.Copy(key, row))

    fun resume(turn: String) = send(Order.Resume(key, turn))

    fun trust(isTrusted: Boolean) = send(Order.Trust(key, isTrusted))

    fun use(choice: Choice) = send(Order.UseModel(key, choice))

    fun hide(note: Note) = send(Order.HideNote(key, note.text))

    /** Stops this in the background, or all of it. */
    fun stopBackground(command: String?) = send(Order.StopBackground(key, command))

    /** Without a command, nothing's output is shown any more. */
    fun showOutput(command: String?) = send(Order.ShowOutput(key, command))

    fun hideEnd(command: Command) = send(Order.HideEnd(key, command.id))

    fun loadAgain() = send(Order.Again(key))

    fun stop() = send(Order.Stop(key))

    fun see(place: Order.See) = send(place)

    fun watch(seen: Order.Watch) = send(seen)

    /** The [ticket] says which version of the question the user has seen. Another one doesn't count. */
    fun answer(question: Int, ticket: Int, answer: Answer) =
        send(Order.Answer(key, question, ticket, answer))

    /** Not everything is allowed here any more. */
    fun askAgain() = send(Order.AskAgain(key))

    /**
     * Shows an image in full size, and those that belong to it beside it: all that the prompt or the
     * answers of the same turn have, or else those of the same row. It's like that in the desktop app.
     */
    fun view(row: Int, index: Int) {
        val at = rows.indexOfFirst { it.id == row }
        val content = rows.getOrNull(at)?.content ?: return
        val isStart = { it: Int -> (rows[it].content as? Content.Prompt)?.isFirst == true }
        val start = (at downTo 0).firstOrNull(isStart) ?: 0
        val end = (at + 1..rows.lastIndex).firstOrNull(isStart) ?: rows.size
        val belongs = { it: Int ->
            when (val other = rows[it].content) {
                is Content.Prompt -> content is Content.Prompt
                is Content.Text,
                is Content.Table -> content is Content.Text || content is Content.Table
                else -> other === content
            }
        }
        val images = { rows: IntRange -> rows.filter(belongs).flatMap { this.rows[it].content.images() } }
        val shown = images(start until end).map { Viewed.Shown(it.sourceIn(key), it.name) }
        if (shown.isNotEmpty()) viewed = Viewed(shown, images(start until at).size + index)
    }

    /** The same for one that an extension has drawn. */
    fun view(image: Image) {
        viewed = Viewed(image, key)
    }

    /** The places of the first and of the last row of a question that nobody has answered yet. */
    fun openQuestion(): IntRange? {
        // It's always one of the last things that have happened.
        val near = (rows.size - NEAR).coerceAtLeast(0)
        val end =
            (rows.lastIndex downTo near).firstOrNull {
                (rows[it].content as? Content.Choice)?.answer == null && rows[it].content is Content.Choice
            } ?: return null
        val start = (end downTo 0).first { rows[it].content is Content.Question }
        return start..end
    }

    /** What's on the screen now. */
    fun whereIsIt(): Order.See? {
        val view = list.layoutInfo
        val first = view.visibleItemsInfo.firstOrNull() ?: return null
        val above = (view.viewportStartOffset - first.offset).coerceAtLeast(0)
        return Order.See(
            key,
            first.key as Int,
            view.visibleItemsInfo.last().key as Int,
            share = if (first.size == 0) 0f else above.toFloat() / first.size,
            isEnd = !list.canScrollForward,
            isMoved = false,
        )
    }

    /**
     * The next picture shows the end. While a finger moves the list, it doesn't, because that would
     * stop it.
     */
    fun goToEnd() {
        if (rows.isNotEmpty() && !list.isScrollInProgress) {
            list.requestScrollToItem(rows.lastIndex, FAR)
        }
    }

    private companion object {
        /** So far below the start of the last row that its end is there, too. */
        const val FAR = 1_000_000

        const val NEAR = 400
    }
}

/** Images that the user looks at in full size, one after the other. */
class Viewed(val images: List<Shown>, val start: Int) {
    /** Only this one. */
    constructor(image: Image, session: SessionKey) :
        this(listOf(Shown(image.sourceIn(session), image.name)), 0)

    class Shown(val source: Pictures.Source, val name: String)
}
