package placeholder.phone

/** What Rust has said in a made-up conversation. `phone-scenes.rs` writes them. */
fun scene(name: String): List<Show> {
    val text = Show::class.java.getResourceAsStream("/scenes/$name.json")!!.readBytes()
    return json.decodeFromString(text.decodeToString())
}

/** A phone with two devices and some sessions, which has heard all of this. */
fun phone(shows: List<Show> = emptyList(), orders: MutableList<Order> = mutableListOf()): Phone {
    val phone = Phone(orders::add)
    phone.take(Show.Hosts(listOf(server, laptop)))
    phone.take(Show.List(Sessions(sessions(), more = 34)))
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
        version = "0.3.0",
        alerts = Alerts.TooOld,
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
        version = "0.3.0",
        alerts = Alerts.Away,
    )

private const val MINUTE = 60_000L
private const val HOUR = 60 * MINUTE

private fun sessions(): List<Session> {
    var count = 0
    fun session(
        title: String,
        section: Section,
        state: State,
        host: Host,
        ago: Long,
        activity: String? = null,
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
            changed = System.currentTimeMillis() - ago,
            started = System.currentTimeMillis() - ago,
            damage = if (state == State.Damaged) "The file is damaged." else null,
        )
    return listOf(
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
        session("Why the cache is slow", Section.New, State.New, server, HOUR),
        session("Update the dependencies", Section.Rest, State.Quiet, server, 5 * HOUR),
        session("Rename the settings page", Section.Rest, State.Quiet, laptop, 26 * HOUR),
        session("An old experiment", Section.Rest, State.Damaged, server, 400 * HOUR),
        session("Try the new parser", Section.Rest, State.Quiet, laptop, 900 * HOUR),
    )
}
