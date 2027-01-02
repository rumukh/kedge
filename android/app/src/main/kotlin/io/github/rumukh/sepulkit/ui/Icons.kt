package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/** Small pictures. Most of them are the ones of the desktop app. */
enum class Icon(private val lines: String, private val isFilled: Boolean = false) {
    Command("M3 4.5l3.5 3.5L3 11.5M8.5 12H13"),
    Edit("M10.5 3.2l2.3 2.3L6 12.3l-3 .7.7-3zM9 4.7L11.3 7"),
    Read("M4 2.5h5l3 3v8H4zM9 2.5v3h3M6 8.5h4M6 11h4"),
    Other("M2.8 8a5.2 5.2 0 1 0 10.4 0a5.2 5.2 0 1 0-10.4 0M5.6 8h4.8M8 5.6v4.8"),
    Thought(
        "M6.2 11.2h3.6M6.8 13.4h2.4M6.2 11.2c0-1.1-.5-1.6-1.1-2.3a3.8 3.8 0 1 1 5.8 0" +
            "c-.6.7-1.1 1.2-1.1 2.3"
    ),
    Group("M3 4.5h10M3 8h10M3 11.5h6"),
    /** What an agent has started. */
    Below("M4 3v4.6c0 1.1.9 2 2 2h6.6M9.9 6.8l2.9 2.8-2.9 2.8"),
    Closed("M6 4l4 4-4 4"),
    Open("M4 6l4 4 4-4"),
    Cross("M4.5 4.5l7 7M11.5 4.5l-7 7"),
    Check("M3.5 8.4l3 3 6-6.8"),
    Warning("M8 2.8l5.8 10.4H2.2zM8 6.5v3M8 11.2v.4"),
    Info("M2.5 8a5.5 5.5 0 1 0 11 0a5.5 5.5 0 1 0-11 0M8 7.4v3.4M8 5.1v.4"),
    Down("M8 3v10M4 9l4 4 4-4"),
    Up("M8 13V3M4 7l4-4 4 4"),
    Copy("M5.5 5.5h7v7h-7zM10.5 5.5v-2h-7v7h2"),
    Task("M5 3h6a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z"),
    Done(
        "M5 3h6a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" +
            "M5.5 8.2l1.8 1.8 3.2-3.8"
    ),
    Extension(
        "M6.3 4.4a1.7 1.7 0 1 1 3.4 0h2.8v2.9a1.7 1.7 0 1 1 0 3.4v2.8H3.5v-2.8" +
            "a1.7 1.7 0 1 0 0-3.4V4.4z"
    ),
    More(
        "M2.5 8a1.1 1.1 0 1 0 2.2 0a1.1 1.1 0 1 0-2.2 0" +
            "M6.9 8a1.1 1.1 0 1 0 2.2 0a1.1 1.1 0 1 0-2.2 0" +
            "M11.3 8a1.1 1.1 0 1 0 2.2 0a1.1 1.1 0 1 0-2.2 0",
        isFilled = true,
    ),
    Add("M8 3.2v9.6M3.2 8h9.6"),
    Less("M3.2 8h9.6"),
    Back("M9.5 3.5L5 8l4.5 4.5"),
    Search("M3 7a4 4 0 1 0 8 0a4 4 0 1 0-8 0M10 10l3.2 3.2"),
    Device("M2.5 3.5h11v7h-11zM6 13h4M8 10.5V13"),
    Stop("M5 4.4h6a.6.6 0 0 1 .6.6v6a.6.6 0 0 1-.6.6H5a.6.6 0 0 1-.6-.6V5a.6.6 0 0 1 .6-.6z", isFilled = true),
    Start("M5.4 3.6v8.8L12.2 8z"),
    Clock("M2.6 8a5.4 5.4 0 1 0 10.8 0a5.4 5.4 0 1 0-10.8 0M8 5v3.2l2.1 1.3"),
    Folder("M2.5 12.5v-9h4L8 5.2h5.5v7.3z"),
    Chats(
        "M2.6 9.4V4.2c0-.6.4-1 1-1h6c.6 0 1 .4 1 1v3.4c0 .6-.4 1-1 1H5.4z" +
            "M12 6.4h.4c.6 0 1 .4 1 1v5.4l-2.6-1.8H7.6c-.5 0-.9-.3-1-.7"
    ),
    Share("M8 10V2.8M5 5.6l3-3 3 3M4.6 7.5H3.2v5.8h9.6V7.5h-1.4"),
    Photo("M2.5 3.5h11v9h-11zM2.5 10.6l3-2.8 2.6 2.3 2.2-1.9 3.2 2.8M9.6 6.2v.1"),
    Camera("M2.5 5h2.6l1-1.7h3.8l1 1.7h2.6v7.5h-11zM5.8 8.6a2.2 2.2 0 1 0 4.4 0a2.2 2.2 0 1 0-4.4 0"),
    Bell("M3.6 11.3h8.8c-.8-.9-1.2-2-1.2-4.6a3.2 3.2 0 0 0-6.4 0c0 2.6-.4 3.7-1.2 4.6zM6.9 13.4h2.2"),
    Archive("M2.8 3.5h10.4v2.7H2.8zM3.8 6.2v6.6h8.4V6.2M6.6 8.7h2.8"),
    Delete("M3 4.5h10M6.2 4.5V3h3.6v1.5M4.4 4.5l.6 8.5h6l.6-8.5M6.9 7l.1 3.6M9.1 7L9 10.6"),
    New("M5 8a3 3 0 1 0 6 0a3 3 0 1 0-6 0", isFilled = true),
    Person("M5.4 5.6a2.6 2.6 0 1 0 5.2 0a2.6 2.6 0 1 0-5.2 0M3 13.4c.4-2.4 2.3-3.7 5-3.7s4.6 1.3 5 3.7"),
    Keys(
        "M2.5 4.5h11v7h-11zM5 7v.1M7 7v.1M9 7v.1M11 7v.1M5.6 9.4h4.8"
    ),
    Refresh("M12.8 6.6A5.2 5.2 0 1 0 13.2 9M13.2 3.4v3.4H9.8"),
    Settings(
        "M2.5 5h5.4M11.1 5h2.4M2.5 11h2.4M8.1 11h5.4" +
            "M7.9 5a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0M4.9 11a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0"
    );

    val picture: ImageVector by lazy {
        val color = SolidColor(Color.Black)
        ImageVector.Builder(name, 24.dp, 24.dp, 16f, 16f)
            .addPath(
                pathData = addPathNodes(lines),
                fill = if (isFilled) color else null,
                stroke = if (isFilled) null else color,
                strokeLineWidth = 1.4f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            )
            .build()
    }
}

/** [label] is for those who can't see it, unless something beside it says the same. */
@Composable
fun Picture(
    icon: Icon,
    label: String?,
    modifier: Modifier = Modifier,
    size: Dp = 18.dp,
    color: Color = look.quiet,
) = Icon(icon.picture, label, modifier.size(size), color)
