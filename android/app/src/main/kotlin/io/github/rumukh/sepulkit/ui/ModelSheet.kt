package io.github.rumukh.sepulkit.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.RadioButton
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.github.rumukh.sepulkit.About
import io.github.rumukh.sepulkit.Choice
import io.github.rumukh.sepulkit.Model
import kotlinx.coroutines.launch

/** The model that an agent uses from the next question on, and how hard it thinks. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ModelSheet(models: List<Model>, about: About, use: (Choice) -> Unit, close: () -> Unit) {
    val places = setOf(SheetValue.Hidden, SheetValue.Expanded)
    val state = rememberBottomSheetState(SheetValue.Hidden, places)
    val scope = rememberCoroutineScope()
    val hide: () -> Unit = {
        scope.launch {
            state.hide()
            close()
        }
    }
    ModalBottomSheet(close, sheetState = state, containerColor = look.background) {
        Models(models, about) {
            if (it != about.choice) use(it)
            hide()
        }
    }
}

@Composable
fun Models(models: List<Model>, about: About, use: (Choice) -> Unit) {
    var choice by remember { mutableStateOf(about.choice ?: Choice("", null, null)) }
    val model = models.find { it.id == choice.model }
    Column(Modifier.navigationBarsPadding()) {
        if (models.isEmpty()) {
            val text = "${about.place} hasn't said yet which models it has."
            return@Column Text(text, Modifier.padding(16.dp), style = look.small)
        }
        LazyColumn(Modifier.weight(1f, fill = false)) {
            items(models, { it.id }) {
                ModelRow(it, it.id == choice.model) { choice = choice.copy(model = it.id) }
            }
        }
        HorizontalDivider(color = look.border)
        Column(Modifier.padding(16.dp), Arrangement.spacedBy(10.dp)) {
            if (model != null) Details(model, choice, about) { choice = it }
            Button(
                { model?.let { use(fitting(choice, it)) } },
                Modifier.fillMaxWidth().heightIn(min = 48.dp),
                enabled = model != null,
            ) {
                Text(if (model == null) "Choose a model" else "Use ${model.name}")
            }
        }
    }
}

/** Another model may not have the same levels. */
private fun fitting(choice: Choice, model: Model): Choice =
    choice.copy(
        level = choice.level?.takeIf { it in model.levels },
        context = context(choice, model)?.tier,
    )

private fun context(choice: Choice, model: Model): Model.Context? =
    model.contexts.find { it.tier == choice.context }
        ?: model.contexts.find { it.isDefault }
        ?: model.contexts.firstOrNull()

@Composable
private fun ModelRow(model: Model, isChosen: Boolean, choose: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .selectable(isChosen, role = Role.RadioButton, onClick = choose)
            .heightIn(min = 52.dp)
            .padding(horizontal = 16.dp, vertical = 6.dp),
        Arrangement.spacedBy(14.dp),
        Alignment.CenterVertically,
    ) {
        RadioButton(isChosen, onClick = null)
        Text(model.name, Modifier.weight(1f), style = look.line)
        Text(model.size, style = look.small)
    }
}

@Composable
private fun Details(model: Model, choice: Choice, about: About, change: (Choice) -> Unit) {
    if (model.levels.isNotEmpty()) {
        val level = choice.level?.takeIf { it in model.levels }
        Part("Thinking") {
            FilterChip(level == null, { change(choice.copy(level = null)) }, { Text("default") })
            for (it in model.levels) {
                FilterChip(level == it, { change(choice.copy(level = it)) }, { Text(it) })
            }
        }
        if (about.price != null && about.choice?.model == model.id && level != about.choice.level) {
            Text(about.price, style = look.small)
        }
    }
    if (model.contexts.isNotEmpty()) {
        val context = context(choice, model)
        Part("Longest conversation") {
            for (it in model.contexts) {
                FilterChip(it == context, { change(choice.copy(context = it.tier)) }, { Text(it.label) })
            }
        }
        if (context != null) Text(context.about, style = look.small)
    }
    val isOther = about.choice != null && about.choice.model != model.id
    val move = about.moves.find { isOther && it.source == model.source }
    val costs = listOfNotNull(move?.about, model.price)
    if (costs.isNotEmpty()) Text(costs.joinToString(" "), style = look.small)
}

@Composable
private fun Part(name: String, content: @Composable () -> Unit) {
    Column {
        val style = look.small.copy(fontWeight = FontWeight.SemiBold)
        Text(name, Modifier.semantics { heading() }, style = style)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) { content() }
    }
}
