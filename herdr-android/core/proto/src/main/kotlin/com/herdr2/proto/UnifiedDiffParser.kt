package com.herdr2.proto

enum class DiffLineKind {
    Context,
    Added,
    Removed,
    Meta,
}

data class DiffLine(
    val kind: DiffLineKind,
    val oldLineNo: Int?,
    val newLineNo: Int?,
    val text: String,
)

data class DiffHunk(
    val header: String,
    val oldStart: Int,
    val newStart: Int,
    val lines: List<DiffLine>,
)

data class SideBySideRow(
    val left: DiffLine?,
    val right: DiffLine?,
)

data class DiffFile(
    val oldPath: String,
    val newPath: String,
    val addedCount: Int,
    val removedCount: Int,
    val hunks: List<DiffHunk>,
) {
    val displayPath: String
        get() = when {
            newPath.isNotBlank() && newPath != "/dev/null" -> newPath
            oldPath.isNotBlank() && oldPath != "/dev/null" -> oldPath
            else -> "(unknown)"
        }

    fun sideBySideRows(): List<SideBySideRow> {
        val out = mutableListOf<SideBySideRow>()
        for (hunk in hunks) {
            out += SideBySideRow(
                left = DiffLine(DiffLineKind.Meta, null, null, hunk.header),
                right = DiffLine(DiffLineKind.Meta, null, null, ""),
            )
            var i = 0
            val lines = hunk.lines
            while (i < lines.size) {
                val cur = lines[i]
                when (cur.kind) {
                    DiffLineKind.Context, DiffLineKind.Meta -> {
                        out += SideBySideRow(cur, cur)
                        i++
                    }
                    DiffLineKind.Removed -> {
                        val removed = mutableListOf<DiffLine>()
                        while (i < lines.size && lines[i].kind == DiffLineKind.Removed) {
                            removed += lines[i++]
                        }
                        val added = mutableListOf<DiffLine>()
                        while (i < lines.size && lines[i].kind == DiffLineKind.Added) {
                            added += lines[i++]
                        }
                        val max = maxOf(removed.size, added.size)
                        for (k in 0 until max) {
                            out += SideBySideRow(removed.getOrNull(k), added.getOrNull(k))
                        }
                    }
                    DiffLineKind.Added -> {
                        out += SideBySideRow(null, cur)
                        i++
                    }
                }
            }
        }
        return out
    }
}

object UnifiedDiffParser {
    private val hunkHeaderRegex = Regex("""^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@(.*)$""")

    fun parse(rawPatch: String): List<DiffFile> {
        if (rawPatch.isBlank()) return emptyList()
        val lines = rawPatch.replace("\r\n", "\n").lines()
        val files = mutableListOf<DiffFile>()

        var oldPath = ""
        var newPath = ""
        var added = 0
        var removed = 0
        var hunks = mutableListOf<DiffHunk>()
        var currentHunkHeader: String? = null
        var currentOldStart = 0
        var currentNewStart = 0
        var oldLine = 0
        var newLine = 0
        var currentLines = mutableListOf<DiffLine>()

        fun flushHunk() {
            val header = currentHunkHeader ?: return
            hunks += DiffHunk(
                header = header,
                oldStart = currentOldStart,
                newStart = currentNewStart,
                lines = currentLines.toList(),
            )
            currentHunkHeader = null
            currentLines = mutableListOf()
        }

        fun flushFile() {
            flushHunk()
            if (oldPath.isNotEmpty() || newPath.isNotEmpty() || hunks.isNotEmpty()) {
                files += DiffFile(
                    oldPath = oldPath,
                    newPath = newPath,
                    addedCount = added,
                    removedCount = removed,
                    hunks = hunks.toList(),
                )
            }
            oldPath = ""
            newPath = ""
            added = 0
            removed = 0
            hunks = mutableListOf()
        }

        for (line in lines) {
            when {
                line.startsWith("diff --git ") -> {
                    flushFile()
                    val parts = line.removePrefix("diff --git ").split(' ')
                    if (parts.size >= 2) {
                        oldPath = parts[0].removePrefix("a/")
                        newPath = parts[1].removePrefix("b/")
                    }
                }
                line.startsWith("--- ") && currentHunkHeader == null -> {
                    oldPath = line.removePrefix("--- ").trim().removePrefix("a/")
                }
                line.startsWith("+++ ") && currentHunkHeader == null -> {
                    newPath = line.removePrefix("+++ ").trim().removePrefix("b/")
                }
                line.startsWith("@@ ") -> {
                    flushHunk()
                    val m = hunkHeaderRegex.matchEntire(line)
                    currentHunkHeader = line
                    currentOldStart = m?.groupValues?.get(1)?.toIntOrNull() ?: 1
                    currentNewStart = m?.groupValues?.get(2)?.toIntOrNull() ?: 1
                    oldLine = currentOldStart
                    newLine = currentNewStart
                }
                currentHunkHeader != null -> {
                    when {
                        line.startsWith("+") -> {
                            added++
                            currentLines += DiffLine(DiffLineKind.Added, null, newLine++, line.drop(1))
                        }
                        line.startsWith("-") -> {
                            removed++
                            currentLines += DiffLine(DiffLineKind.Removed, oldLine++, null, line.drop(1))
                        }
                        line.startsWith(" ") -> {
                            currentLines += DiffLine(DiffLineKind.Context, oldLine++, newLine++, line.drop(1))
                        }
                        line.startsWith("\\ No newline") -> {
                            currentLines += DiffLine(DiffLineKind.Meta, null, null, line)
                        }
                    }
                }
            }
        }
        flushFile()
        return files
    }
}
