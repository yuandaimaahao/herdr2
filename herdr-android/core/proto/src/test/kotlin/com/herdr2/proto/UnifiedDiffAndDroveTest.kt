package com.herdr2.proto

import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class UnifiedDiffAndDroveTest {
    @Test
    fun parsesUnifiedDiffAndComputesSideBySideRows() {
        val patch = """
            diff --git a/src/main.rs b/src/main.rs
            index 1111111..2222222 100644
            --- a/src/main.rs
            +++ b/src/main.rs
            @@ -10,4 +10,5 @@ fn main() {
             let a = 1;
            -let b = 2;
            +let b = 20;
            +let c = 30;
             println!("{a}");
        """.trimIndent()

        val files = UnifiedDiffParser.parse(patch)
        assertEquals(1, files.size)
        val f = files[0]
        assertEquals("src/main.rs", f.displayPath)
        assertEquals(2, f.addedCount)
        assertEquals(1, f.removedCount)
        assertEquals(1, f.hunks.size)

        val rows = f.sideBySideRows()
        // 1 meta + 1 context + 2 paired change rows + 1 context = 5
        assertEquals(5, rows.size)
        assertEquals("let b = 2;", rows[2].left?.text)
        assertEquals("let b = 20;", rows[2].right?.text)
        assertNull(rows[3].left)
        assertEquals("let c = 30;", rows[3].right?.text)
    }

    @Test
    fun parsesDroveSnapshotAndBuildsTopologicalDagLayers() {
        val sample = """
            {
              "run": {"id": "run_1", "name": "Build Android", "objective": "Ship M5", "status": "active", "cwd": "/repo"},
              "tasks": [
                {"id": "t1", "key": "design", "title": "Design", "status": "succeeded", "deps": []},
                {"id": "t2", "key": "backend", "title": "Gateway", "status": "running", "deps": ["design"]},
                {"id": "t3", "key": "android", "title": "Android UI", "status": "running", "deps": ["design"]},
                {"id": "t4", "key": "verify", "title": "E2E Verify", "status": "pending", "deps": ["backend", "android"]}
              ],
              "workers": [
                {"id": "w1", "name": "coder-1", "role": "coder", "state": "busy", "currentTaskId": "t2", "totals": {"tokens": 12000, "cost": 0.12}}
              ],
              "pendingMessages": [
                {"id": "m1", "kind": "question", "from": "worker:w1", "subject": "Port?", "body": "Use 7798?", "options": ["Yes", "No"], "needsAction": true}
              ],
              "stats": {"tokens": 15000, "cost": 0.18}
            }
        """.trimIndent()

        val snap = DroveModels.parseRunSnapshot(JsonRpc.json.parseToJsonElement(sample).jsonObject)
        assertNotNull(snap)
        val layers = snap!!.topologicalLayers()
        assertEquals(3, layers.size)
        assertEquals(listOf("design"), layers[0].map { it.key })
        assertEquals(listOf("backend", "android"), layers[1].map { it.key })
        assertEquals(listOf("verify"), layers[2].map { it.key })
        assertEquals(1, snap.pendingMessages.size)
        assertEquals(15000L, snap.totalTokens)
    }
}
