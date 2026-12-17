package com.herdr2.proto

import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class WorkspaceModelsTest {
    private fun obj(json: String) = JsonRpc.json.parseToJsonElement(json).jsonObject

    @Test
    fun parseFsListMapsEntriesAndSkipsMalformedOnes() {
        val root = """
            {"path":"/repo/src","truncated":true,"entries":[
              {"name":"main.rs","kind":"file","size":1234,"mtime_ms":1700000000000},
              {"name":"assets","kind":"dir"},
              {"name":"link","kind":"symlink","size":0},
              {"size":10},
              "not-an-object"
            ]}
        """.trimIndent()

        val model = WorkspaceModels.parseFsList(obj(root))
        assertEquals("/repo/src", model.path)
        assertTrue(model.truncated)
        assertEquals(3, model.entries.size)

        val main = model.entries[0]
        assertEquals("main.rs", main.name)
        assertEquals("file", main.kind)
        assertEquals(1234L, main.size)
        assertEquals(1_700_000_000_000L, main.mtimeMs)
        assertFalse(main.isDir)

        val assets = model.entries[1]
        assertEquals("dir", assets.kind)
        assertTrue(assets.isDir)
        assertEquals(0L, assets.size)

        val link = model.entries[2]
        assertEquals("symlink", link.kind)
        assertFalse(link.isDir)
    }

    @Test
    fun parseFsListToleratesEmptyObject() {
        val model = WorkspaceModels.parseFsList(obj("{}"))
        assertEquals("", model.path)
        assertFalse(model.truncated)
        assertTrue(model.entries.isEmpty())
    }

    @Test
    fun parseFileReadAppliesDefaultsForMissingFields() {
        val full = WorkspaceModels.parseFileRead(
            "f.txt",
            obj("""{"text":"a\nb","first":10,"last":11,"lines":100}"""),
        )
        assertEquals("f.txt", full.path)
        assertEquals("a\nb", full.text)
        assertEquals(10, full.firstLine)
        assertEquals(11, full.lastLine)
        assertEquals(100, full.totalLines)

        val empty = WorkspaceModels.parseFileRead("other.txt", obj("{}"))
        assertEquals("other.txt", empty.path)
        assertEquals("", empty.text)
        assertEquals(1, empty.firstLine)
        assertEquals(0, empty.lastLine)
        assertEquals(0, empty.totalLines)
    }

    @Test
    fun parseCheckpointListParsesFilesAndSkipsInvalidEntries() {
        val root = """
            {"checkpoints":[
              {"turn":3,"ref_name":"refs/herdr2/turn-3","commit_oid":"abc123","prompt":"fix bug",
               "label":"wip","label_source":"user","ts_ms":1700000001000,"files":[
                 {"path":"a.rs","status":"M"},{"path":"b.rs"},{"nope":1}]},
              {"ref_name":"missing-turn"},
              42
            ]}
        """.trimIndent()

        val checkpoints = WorkspaceModels.parseCheckpointList(obj(root))
        assertEquals(1, checkpoints.size)
        val cp = checkpoints[0]
        assertEquals(3L, cp.turn)
        assertEquals("refs/herdr2/turn-3", cp.refName)
        assertEquals("abc123", cp.commitOid)
        assertEquals("fix bug", cp.prompt)
        assertEquals("wip", cp.label)
        assertEquals("user", cp.labelSource)
        assertEquals(1_700_000_001_000L, cp.tsMs)
        assertEquals(2, cp.files.size)
        assertEquals("a.rs", cp.files[0].path)
        assertEquals("M", cp.files[0].status)
        assertEquals("b.rs", cp.files[1].path)
        assertEquals("M", cp.files[1].status) // default status when missing
    }

    @Test
    fun parseCheckpointListReturnsEmptyForMissingField() {
        assertTrue(WorkspaceModels.parseCheckpointList(obj("{}")).isEmpty())
    }

    @Test
    fun parseCheckpointDiffParsesPatchIntoDiffFiles() {
        val patch = """
            diff --git a/src/main.rs b/src/main.rs
            --- a/src/main.rs
            +++ b/src/main.rs
            @@ -1,2 +1,3 @@
             old
            -removed
            +added
            +new
             context
        """.trimIndent()
        val model = WorkspaceModels.parseCheckpointDiff(
            buildJsonObject {
                put("from_turn", 2)
                put("to_turn", 3)
                put("truncated", true)
                put("patch", patch)
            },
        )
        assertEquals(2L, model.fromTurn)
        assertEquals(3L, model.toTurn)
        assertEquals(patch, model.patch)
        assertTrue(model.truncated)
        assertEquals(1, model.files.size)
        assertEquals("src/main.rs", model.files[0].displayPath)
        assertEquals(2, model.files[0].addedCount)
        assertEquals(1, model.files[0].removedCount)
    }

    @Test
    fun parseCheckpointDiffDefaultsAndEmptyPatch() {
        val model = WorkspaceModels.parseCheckpointDiff(obj("{}"))
        assertEquals(0L, model.fromTurn)
        assertEquals(0L, model.toTurn)
        assertEquals("", model.patch)
        assertFalse(model.truncated)
        assertTrue(model.files.isEmpty())
    }
}
