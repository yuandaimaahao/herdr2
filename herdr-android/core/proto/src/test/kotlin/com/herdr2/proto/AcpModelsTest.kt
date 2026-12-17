package com.herdr2.proto

import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AcpModelsTest {
    @Test
    fun parsesAllTranscriptEntryKinds() {
        val sample = """
            {
              "text": "ok",
              "complete": true,
              "how": "transcript",
              "entries": [
                {"kind": "user", "turn": 1, "text": "Fix bug", "ts_ms": 100},
                {"kind": "thought", "turn": 1, "text": "Checking logs...", "ts_ms": 101},
                {"kind": "tool_call", "turn": 1, "id": "tc1", "title": "Edit main.rs", "tool_kind": "edit", "status": "completed", "detail": "+1 -1", "ts_ms": 102},
                {"kind": "plan", "turn": 1, "items": ["Inspect", "Fix", "Test"], "ts_ms": 103},
                {"kind": "permission", "turn": 1, "title": "Run cargo test", "outcome": "approved", "ts_ms": 104},
                {"kind": "assistant", "turn": 1, "text": "Done!", "attachments": [{"kind": "image", "name": "out.png", "mime_type": "image/png"}], "ts_ms": 105},
                {"kind": "error", "turn": 2, "message": "timeout", "ts_ms": 106},
                {"kind": "stderr", "text": "warn: deprecated", "ts_ms": 107}
              ]
            }
        """.trimIndent()
        val root = JsonRpc.json.parseToJsonElement(sample).jsonObject
        val entries = AcpModels.parseTranscriptEntries(root)
        assertEquals(8, entries.size)
        assertTrue(entries[0] is TranscriptEntry.User)
        assertTrue(entries[1] is TranscriptEntry.Thought)
        val tc = entries[2] as TranscriptEntry.ToolCall
        assertEquals("Edit main.rs", tc.title)
        assertEquals("completed", tc.status)
        val plan = entries[3] as TranscriptEntry.Plan
        assertEquals(listOf("Inspect", "Fix", "Test"), plan.items)
        val assistant = entries[5] as TranscriptEntry.Assistant
        assertEquals(1, assistant.attachments.size)
        assertEquals("out.png", assistant.attachments[0].name)
        assertTrue(entries[6] is TranscriptEntry.Error)
        assertTrue(entries[7] is TranscriptEntry.Stderr)
    }

    @Test
    fun parsesPendingPermissionAndQuestionSchemas() {
        val permJson = """
            {
              "request_id": "req_1",
              "session_id": "sess_1",
              "title": "Run shell: cargo test",
              "kind": "execute",
              "options": [
                {"option_id": "allow_once", "name": "Allow once", "kind": "allow_once"},
                {"option_id": "reject_once", "name": "Reject", "kind": "reject_once"}
              ]
            }
        """.trimIndent()
        val perm = AcpModels.parsePendingPermission(JsonRpc.json.parseToJsonElement(permJson))
        assertNotNull(perm)
        assertEquals("req_1", perm!!.requestId)
        assertEquals(2, perm.options.size)
        assertEquals("allow_once", perm.options[0].optionId)

        val qJson = """
            {
              "request_id": "q_1",
              "session_id": "sess_1",
              "title": "Choose deployment mode",
              "questions": [
                {
                  "id": "mode",
                  "header": "Mode",
                  "question": "Which mode should we enable?",
                  "multi_select": false,
                  "allow_custom": true,
                  "options": [
                    {"value": "frp", "label": "Self-hosted frp", "description": "Single port over VPS"}
                  ]
                }
              ]
            }
        """.trimIndent()
        val q = AcpModels.parsePendingQuestion(JsonRpc.json.parseToJsonElement(qJson))
        assertNotNull(q)
        assertEquals("Choose deployment mode", q!!.title)
        assertEquals(1, q.questions.size)
        assertEquals("frp", q.questions[0].options[0].value)
    }
}
