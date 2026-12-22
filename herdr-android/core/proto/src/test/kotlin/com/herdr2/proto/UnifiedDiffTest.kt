package com.herdr2.proto

import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class UnifiedDiffTest {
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
}
