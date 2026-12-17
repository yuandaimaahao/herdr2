package com.herdr2.proto

import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class DroveModelsEdgeTest {
    private fun task(key: String, vararg deps: String) = DroveTaskModel(
        id = "id-$key",
        key = key,
        title = key.uppercase(),
        status = "pending",
        phase = null,
        role = null,
        deps = deps.toList(),
        summary = null,
        workerId = null,
    )

    private fun snapshot(tasks: List<DroveTaskModel>) = DroveRunSnapshotModel(
        run = DroveRunSummaryModel(
            id = "r1",
            name = "run",
            objective = "obj",
            status = "active",
            cwd = "/repo",
            createdAt = "2026-01-01T00:00:00Z",
            taskCounts = DroveTaskCounts(),
        ),
        tasks = tasks,
        workers = emptyList(),
        pendingMessages = emptyList(),
        totalTokens = 0L,
        totalCost = 0.0,
    )

    @Test
    fun topologicalLayersToleratesDependencyCycles() {
        // a <-> b form a cycle, d depends on itself, c is independent. The cyclic guard must
        // keep depth computation finite instead of recursing forever.
        val layers = snapshot(
            listOf(task("a", "b"), task("b", "a"), task("c"), task("d", "d")),
        ).topologicalLayers()

        assertEquals(
            listOf(listOf("c"), listOf("b", "d"), listOf("a")),
            layers.map { layer -> layer.map { it.key } },
        )
    }

    @Test
    fun topologicalLayersReturnsEmptyWithoutTasks() {
        assertTrue(snapshot(emptyList()).topologicalLayers().isEmpty())
    }

    @Test
    fun parseRunsListSupportsFlatAndNestedShapes() {
        val root = """
            {"runs":[
              {"id":"r1","objective":"Ship the gateway\nfast"},
              {"run":{"id":"r2","objective":"nested run","status":"paused","cwd":"/tmp"},
               "taskCounts":{"total":5,"ready":2,"awaiting_approval":1}}
            ]}
        """.trimIndent()

        val runs = DroveModels.parseRunsList(JsonRpc.json.parseToJsonElement(root).jsonObject)
        assertEquals(2, runs.size)

        assertEquals("r1", runs[0].id)
        assertEquals("Ship the gateway", runs[0].name) // first objective line fallback
        assertEquals("active", runs[0].status)
        assertEquals(0, runs[0].taskCounts.total)

        assertEquals("r2", runs[1].id)
        assertEquals("nested run", runs[1].name)
        assertEquals("paused", runs[1].status)
        assertEquals("/tmp", runs[1].cwd)
        assertEquals(5, runs[1].taskCounts.total)
        assertEquals(2, runs[1].taskCounts.pending) // ready merged into pending
        assertEquals(1, runs[1].taskCounts.awaitingApproval)
    }

    @Test
    fun parseRunsListReturnsEmptyForMissingRuns() {
        assertTrue(
            DroveModels.parseRunsList(JsonRpc.json.parseToJsonElement("{}").jsonObject).isEmpty(),
        )
    }
}
