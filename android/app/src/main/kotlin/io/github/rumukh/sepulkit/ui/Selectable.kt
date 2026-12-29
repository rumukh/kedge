package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.text.selection.SelectionState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier

/**
 * Lets the user select and copy what's in here.
 *
 * What they've selected is gone after they were on another screen, or if Android has started this one
 * again, for example because they've turned the phone. Compose would bring it back, but version 1.13.1
 * crashes if that's more than one paragraph.
 */
@Composable
fun Selectable(modifier: Modifier = Modifier, content: @Composable () -> Unit) =
    SelectionContainer(remember { SelectionState() }, modifier, content)
