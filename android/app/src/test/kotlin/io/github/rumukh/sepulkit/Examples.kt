package io.github.rumukh.sepulkit

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import java.io.File
import kotlin.random.Random
import kotlinx.coroutines.Dispatchers

/** The file of a made-up picture: a window with something in it. Each [name] has another one. */
fun drawing(name: String, width: Int, height: Int): String {
    val picture = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
    val random = Random(name.hashCode())
    val paint = Paint()
    Canvas(picture).run {
        drawColor(Color.rgb(250, 250, 252))
        val line = height / 30f
        paint.color = Color.HSVToColor(floatArrayOf(random.nextFloat() * 360, 0.5f, 0.5f))
        drawRect(0f, 0f, width.toFloat(), line * 2, paint)
        paint.color = Color.rgb(205, 210, 220)
        for (row in 2..13) {
            val top = row * line * 2
            drawRect(width * 0.08f, top, width * (0.3f + 0.6f * random.nextFloat()), top + line, paint)
        }
    }
    val file = File.createTempFile("drawing", ".png").apply { deleteOnExit() }
    file.outputStream().use { picture.compress(Bitmap.CompressFormat.PNG, 100, it) }
    return file.path
}

/** What Rust has said in a made-up conversation. `phone-scenes.rs` writes them. */
fun scene(name: String): List<Show> {
    val text = Show::class.java.getResourceAsStream("/scenes/$name.json")!!.readBytes()
    return json.decodeFromString(text.decodeToString())
}

/** The user has looked for this [word], and it's in this [row]. */
fun List<Show>.foundIn(row: Int, word: String): List<Show> = map { show ->
    fun mark(item: Item): Item {
        val content = item.content as? Content.Text ?: return item
        if (item.id != row) return item
        val start = content.text.text.indexOf(word)
        val styles = content.text.styles + intArrayOf(start, start + word.length, Looks.FOUND)
        return item.copy(content = content.copy(text = Rich(content.text.text, styles, content.text.links)))
    }
    if (show !is Show.Rows) return@map show
    val changes = show.changes.map { it.copy(rows = it.rows.map(::mark)) }
    show.copy(changes = changes, place = Place(row, 0f, isFound = true))
}

/** The same in a session that an automation has made. */
fun List<Show>.inRun(scope: Scope): List<Show> = map { show ->
    when (show) {
        is Show.Talk -> show.copy(talk = show.talk.copy(scope = scope))
        is Show.Rows -> show.copy(changes = show.changes.map { it.copy(rows = it.rows.map { row -> row.inRun(scope) }) })
        else -> show
    }
}

private fun Item.inRun(scope: Scope): Item {
    val choice = content as? Content.Choice ?: return this
    return copy(content = choice.copy(offersAll = scope))
}

/** A phone with two devices and some sessions, which has heard all of this. */
fun phone(shows: List<Show> = emptyList(), orders: MutableList<Order> = mutableListOf()): Phone {
    lateinit var phone: Phone
    val send = { order: Order ->
        orders += order
        if (order is Order.LoadImage) {
            val rows = shows.filterIsInstance<Show.Rows>().flatMap { it.changes }.flatMap { it.rows }
            val image = rows.flatMap { it.content.images() }.find { it.id == order.image }
            val usual = if (order.image.startsWith("part-")) listOf(900, 300) else listOf(900, 1_600)
            val (width, height) = image?.size ?: usual
            val picture =
                if (image?.isMissing == true) Loaded.Failed("Sepulkit didn't find this image.")
                else Loaded.There(drawing(order.image, width, height))
            phone.take(Show.Image(order.image, order.most, picture))
        }
    }
    phone = Phone({
        send(it)
        // Somebody has opened a panel.
        if (it is Order.OpenPanel) shows.filterIsInstance<Show.Panel>().forEach(phone::take)
    }, Pictures(send, Dispatchers.Unconfined))
    phone.take(Show.Hosts(listOf(server, laptop)))
    phone.take(Show.List(Sessions(sessions(), more = 34, archived = 12)))
    shows.forEach(phone::take)
    for (session in shows.filterIsInstance<Show.Talk>()) {
        phone.take(Show.Draft(session.session, ""))
    }
    return phone
}

private val server =
    Host(
        id = "3k9q-example",
        name = "server",
        address = "server.example:4750",
        canChange = true,
        connection = Connection.There,
        problem = null,
        seen = null,
        isForgotten = false,
        version = "0.3.0",
        alerts = Alerts.TooOld,
        hasChats = true,
    )

private val laptop =
    Host(
        id = "7yk3-example",
        name = "laptop",
        address = "192.0.2.7:4750",
        canChange = false,
        connection = Connection.Away,
        problem = "Nobody answers at 192.0.2.7:4750.",
        seen = System.currentTimeMillis() - 5 * HOUR,
        isForgotten = false,
        version = "0.3.0",
        alerts = Alerts.Away,
    )

private fun folder(shown: String) = Folder(shown, shown.substringAfterLast('/'), shown)

val recentFolders =
    Show.Folders(
        server.id,
        Folders.Recent(listOf("~/work/website", "~/work/app", "/srv/tools/backup").map(::folder)),
    )

val oneFolder =
    Show.Folders(
        server.id,
        Folders.Inside(
            folder = folder("~/work"),
            canWork = true,
            above = "~",
            folders = listOf("app", "experiments", "website", ".cache").map { folder("~/work/$it") },
            isComing = false,
            problem = null,
        ),
    )

/** Something goes on next to the agent. If it was stopped, that's what the user has to see. */
fun background(isStopped: Boolean): Strip {
    val server =
        Command(
            "1",
            "npm run dev -- --port 5173",
            "server",
            System.currentTimeMillis() - 2 * HOUR,
            isRunning = true,
            isStopping = false,
            output = "ready in 412 ms\nGET / 200\nGET /main.js 200".takeIf { isStopped },
        )
    val broken =
        server.copy(
            id = "2",
            line = "python -m http.server 8080",
            about = "has ended with exit code 1",
            isRunning = false,
        )
    val tests =
        server.copy(
            id = "3",
            line = "cargo test --workspace --release -- --include-ignored",
            about = "",
            isStopping = true,
            output = null,
        )
    return if (isStopped) {
        val head = "The agent has stopped, but this goes on:"
        Strip(head, canFold = false, canStopAll = true, listOf(server, tests))
    } else {
        val waits = tests.copy(about = "the agent waits for it", isStopping = false)
        val all = listOf(server, waits, broken)
        Strip("3 in the background", canFold = true, canStopAll = true, all)
    }
}

val newSession =
    Show.Talk(
        SessionKey(server.id, "ahp-session:/new"),
        About(
            title = "New session",
            project = "website",
            place = "server",
            folder = "~/work/website",
            isNew = true,
            model = "Example Large · high",
            choice = Choice("large", "high", null),
            price = "Another level costs about 2 credits, because the model reads everything again.",
            isThere = true,
            notes =
                listOf(
                    Note(
                        "Do you trust what's in \"website\" on server? If you do, the agent works in it " +
                            "without asking, and follows its instructions. If you don't, it asks before " +
                            "every change.",
                        isObstacle = true,
                        Way.Trust,
                    )
                ),
        ),
    )

/** Somebody only wants to ask something. */
val newChat =
    Show.Talk(
        SessionKey(server.id, "ahp-session:/new-chat"),
        About(
            title = "New chat",
            isChat = true,
            place = "server",
            isNew = true,
            model = "Example Large · high",
            choice = Choice("large", "high", null),
            isThere = true,
            notes =
                listOf(
                    Note(
                        "The agent can do the same as anywhere else, but it knows nothing of your projects. What it " +
                            "makes is in a folder of its own, and goes together with the chat when you delete it.",
                        isObstacle = false,
                        Way.None,
                    )
                ),
        ),
    )

val models =
    listOf(
        Model(
            "large",
            "Example Large",
            "200k tokens",
            listOf("low", "medium", "high", "xhigh"),
            listOf(
                Model.Context("short", "200k", "Up to 200k tokens, at the usual price.", true),
                Model.Context("long", "1M", "Up to 1M tokens. From 200k on, it costs twice as much.", false),
            ),
        ),
        Model("small", "Example Small", "128k tokens", listOf("low", "high"), emptyList()),
        Model("plain", "Example Plain", "64k tokens", emptyList(), emptyList()),
    )

/** The user also has keys for two companies, and looks at a model of the second one. */
val modelsOfCompanies =
    listOf("claude-opus-5.6" to "Claude Opus 5.6", "gpt-6.2-sol" to "GPT-6.2 Sol")
        .map { (id, name) -> Model(id, name, "200k tokens", listOf("low", "medium", "high"), emptyList()) } +
        Model(
            "anthropic/claude-opus-5.6",
            "Claude Opus 5.6 · Anthropic",
            "936k tokens",
            listOf("low", "medium", "high"),
            emptyList(),
            "A million tokens cost $5 in and $25 out.",
            "anthropic",
        ) +
        Model(
            "openrouter/deepseek/deepseek-v4",
            "DeepSeek V4 · OpenRouter",
            "256k tokens",
            listOf("low", "medium", "high"),
            emptyList(),
            "A million tokens cost $0.28 in and $0.42 out.",
            "openrouter",
        )

/** A conversation with a model of Copilot, which would cost something to read again. */
val aboutCompanies =
    About(
        title = "Drafts survive a crash",
        place = "server",
        model = "Claude Opus 5.6 · high",
        choice = Choice("claude-opus-5.6", "high", null),
        moves =
            listOf(
                Move(null, "This model would have to read everything first, too."),
                Move("anthropic", "This conversation would go to Anthropic, which reads all of it first."),
                Move("openrouter", "This conversation would go to OpenRouter, which reads all of it first."),
            ),
        isThere = true,
    )

private const val MINUTE = 60_000L
private const val HOUR = 60 * MINUTE

/** An automation that somebody has a look at: each of its last runs is there, and one of them has failed. */
fun runs(isOpen: Boolean): Sessions {
    val now = System.currentTimeMillis()
    fun run(id: Int, ago: Long, result: String?, state: State = State.New, inRuns: InRuns? = InRuns.Result) =
        Session(
            key = SessionKey(server.id, "ahp-session:/run-$id"),
            title = if (inRuns == InRuns.Title) "The one with the new compiler" else "Nightly build",
            section = Section.NeedsYou,
            state = state,
            project = "app",
            place = "server",
            isThere = true,
            activity = null,
            isRead = state == State.Quiet,
            isArchived = false,
            changed = now - ago,
            started = now - ago,
            damage = null,
            isRun = true,
            result = result,
            inRuns = inRuns,
        )
    val problem = "There isn't enough space for the build. It needs 12 GB, and there are only 3 GB left."
    val each =
        listOf(
            run(4, 7 * HOUR, "All 412 tests pass."),
            run(3, 31 * HOUR, problem, State.Failed),
            run(2, 55 * HOUR, "All 409 tests pass, but 3 of them were slow.", State.Quiet, InRuns.Title),
            run(1, 79 * HOUR, null, State.Quiet),
        )
    val all = each.map { it.key.session }
    val row = each[1].copy(inRuns = null, runs = Runs("nightly", all, new = 2, goingOn = 0, isOpen))
    val others = sessions().filter { it.section == Section.Working || it.section == Section.New }
    return Sessions(listOf(row) + (if (isOpen) each else emptyList()) + others)
}

/** Somebody has looked for "cache", and one of their computers isn't there. */
fun found(): Sessions {
    val now = System.currentTimeMillis()
    val word = Regex("cache", RegexOption.IGNORE_CASE)
    fun said(id: Int, title: String, ago: Long, isOwn: Boolean, text: String, host: Host = server) =
        Mention(
            session = SessionKey(host.id, "ahp-session:/said-$id"),
            title = title,
            project = "app",
            place = host.name,
            isThere = true,
            isArchived = id == 3,
            at = now - ago,
            isOwn = isOwn,
            text =
                Rich(
                    text,
                    word.findAll(text)
                        .flatMap { listOf(it.range.first, it.range.last + 1, Looks.FOUND) }
                        .toList()
                        .toIntArray(),
                ),
            spot = Spot(null, "turn-$id", null, "cache"),
        )
    val prompts =
        listOf(
            said(1, "Update the dependencies", 5 * HOUR, true, "…and can we do without the cache? I'd rather not have files that nobody understands."),
            said(2, "Speed on Windows", 300 * HOUR, true, "Measure it with an empty cache as well"),
        )
    val answers =
        listOf(
            said(3, "An old experiment with a name that doesn't fit into one line", 400 * HOUR, false, "…so the cache only stores what was read twice. A larger Cache made no difference in any of the runs."),
            said(4, "Translate the manual", 410 * HOUR, false, "Sub-agent: 12 places mention the cache."),
        )
    return Sessions(
        sessions().filter { word.containsMatchIn(it.title) },
        mentions =
            listOf(
                Mentions("In your prompts", prompts, more = 0, key = ""),
                Mentions("In answers", answers, more = 7, key = "answers"),
            ),
        gaps = listOf("What was said on laptop is missing, because there's no connection to it."),
    )
}

/**
 * An agent has given work to others, and one of those to two more. Another one has tested something with many, and
 * some are left over from a session that's gone.
 */
fun families(isOpen: Boolean): Sessions {
    fun session(id: String, title: String, section: Section, state: State, ago: Long, level: Int = 0) =
        Session(
            key = SessionKey(server.id, "ahp-session:/$id"),
            title = title,
            level = level,
            section = section,
            state = state,
            project = "sepulkit",
            place = "server",
            isThere = true,
            activity = null,
            isRead = state == State.Quiet,
            isArchived = false,
            changed = System.currentTimeMillis() - ago,
            started = System.currentTimeMillis() - ago,
            damage = null,
        )
    fun ids(vararg ids: String) = ids.map { "ahp-session:/$it" }
    val work = Section.Working
    val asks = session("scrolls", "Measure how it scrolls", Section.NeedsYou, State.Asks, MINUTE)
    val failed = session("others", "Find out how others show it", Section.NeedsYou, State.Failed, 80 * MINUTE)
    val plan = session("plan", "Plan the next version", work, State.Works, 2 * MINUTE)
    val below = ids("window", "phone", "scrolls", "letters", "host", "others", "words")
    val list = session("phone", "The list on the phone", work, State.Works, 9 * MINUTE, level = 1)
    val open =
        listOf(
            session("window", "The window for it", work, State.Works, 4 * MINUTE, level = 1),
            list.copy(below = Below(ids("scrolls", "letters"), isOpen = true)),
            asks.copy(section = work, level = 2),
            session("letters", "Look at it with large letters", work, State.Quiet, 50 * MINUTE, level = 2),
            session("host", "What the host has to know for it", work, State.New, 31 * MINUTE, level = 1),
            failed.copy(section = work, level = 1),
            session("words", "Words for the release notes", work, State.Quiet, 3 * HOUR, level = 1),
        )
    val hearing = session("hearing", "Which models can hear a recording?", Section.Rest, State.Quiet, 20 * HOUR)
    val tests = (1..12).map { "ahp-session:/test-$it" }
    val left = session("left", "Left over from deleted sessions", Section.Rest, State.Quiet, 140 * HOUR)
    return Sessions(
        listOf(
            asks.copy(from = "The list on the phone"),
            failed.copy(from = "Plan the next version"),
            plan.copy(below = Below(below, State.New.takeIf { !isOpen }, isOpen), activity = "Waiting for two others"),
        ) +
            (if (isOpen) open else emptyList()) +
            listOf(
                session("pipe", "Why does the pipe close early?", Section.New, State.New, 48 * MINUTE),
                session("drafts", "Drafts survive a crash", Section.Rest, State.Quiet, 5 * HOUR),
                hearing.copy(below = Below(tests)),
                left.copy(
                    project = null,
                    runs = Runs("left", ids("left", "right", "middle"), 0, 0, isOpen = false, areLeftOver = true),
                ),
                session("menu", "The menu jumps on small screens", Section.Rest, State.Quiet, 150 * HOUR),
            )
    )
}

/** What the user reads before all of this goes. */
val beforeDeleting =
    Before(
        Fate.Delete,
        listOf("plan", "window", "phone", "scrolls", "letters").map { SessionKey(server.id, "ahp-session:/$it") },
        "Delete “Plan the next version” and the 4 sessions below it on server?",
        "Their conversations will be gone for good. Files that the agents have changed stay as they are.\n\n" +
            "4 of them are still at work, and stop for that.",
        listOf(
            Before.One(State.Works, "Plan the next version", note = "still at work"),
            Before.One(State.Works, "The window for it", level = 1, note = "still at work"),
            Before.One(State.Works, "The list on the phone", level = 1, note = "still at work"),
            Before.One(State.Asks, "Measure how it scrolls", level = 2, note = "waits for you"),
            Before.One(State.Quiet, "Look at it with large letters", level = 2),
        ),
        yes = "Delete all 5",
        canSpare = true,
    )

private fun sessions(): List<Session> {
    var count = 0
    fun session(
        title: String,
        section: Section,
        state: State,
        host: Host,
        ago: Long,
        activity: String? = null,
        unsent: Int = 0,
        background: InBackground = InBackground.Nothing,
    ) =
        Session(
            key = SessionKey(host.id, "ahp-session:/${count++}"),
            title = title,
            section = section,
            state = state,
            project = if (count % 3 == 0) "website" else "app",
            place = host.name,
            isThere = host.connection == Connection.There,
            activity = activity,
            unsent = unsent,
            isRead = state != State.New && state != State.Failed,
            isArchived = false,
            background = background,
            changed = System.currentTimeMillis() - ago,
            started = System.currentTimeMillis() - ago,
            damage = if (state == State.Damaged) "The file is damaged." else null,
        )
    return listOf(
        session("Compare both parsers", Section.Unsent, State.Draft, server, 0),
        session("Look for dead links", Section.Unsent, State.Waits, laptop, 0, unsent = 1),
        session("Publish the crate", Section.NeedsYou, State.Asks, server, MINUTE / 2),
        session("Translate the manual", Section.NeedsYou, State.Failed, server, 12 * MINUTE),
        session(
            "Make the cache faster, and add a test for a damaged index",
            Section.Working,
            State.Works,
            server,
            2 * MINUTE,
            "Running cargo test --package cache a_damaged_index",
        ),
        session(
            "Why the cache is slow",
            Section.New,
            State.New,
            server,
            HOUR,
            background = InBackground.HasEnded,
        ),
        session("Look for new issues", Section.New, State.New, server, 3 * HOUR).copy(
            isRun = true,
            result = "Two people can't start the app after the last update.",
            runs = Runs("issues", (1..24).map { "ahp-session:/issues-$it" }, new = 23, goingOn = 0, isOpen = false),
        ),
        session(
            "Update the dependencies",
            Section.Rest,
            State.Quiet,
            server,
            5 * HOUR,
            background = InBackground.Runs,
        ),
        session("Which tyres fit a 622 rim?", Section.Rest, State.Quiet, server, 7 * HOUR).copy(project = "Chat"),
        session("Rename the settings page", Section.Rest, State.Quiet, laptop, 26 * HOUR, unsent = 1),
        session("An old experiment", Section.Rest, State.Damaged, server, 400 * HOUR),
        session("Try the new parser", Section.Rest, State.Quiet, laptop, 900 * HOUR),
    )
}
