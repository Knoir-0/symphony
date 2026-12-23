package dev.knoir.symphony

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.util.Base64
import android.util.Log
import java.io.ByteArrayOutputStream

/**
 * Storage Access Framework (SAF) workspace bridge for Android.
 *
 * Implements bounded `list_dir`, `find_files`, `read_file`, `grep_search`, and scoped file
 * mutations (`write_file`, `delete_file`, `move_file`) over a persisted
 * `ACTION_OPEN_DOCUMENT_TREE` `content://` URI without requiring `MANAGE_EXTERNAL_STORAGE`.
 */
object SymphonySafBridge {
    private const val TAG = "SymphonySafBridge"
    private const val MAX_WALK_NODES = 2_000
    private const val MAX_WALK_DEPTH = 12
    private const val MAX_GREP_FILE_BYTES = 512 * 1024
    private const val MAX_WRITE_FILE_BYTES = 512 * 1024
    // Using application/octet-stream prevents Android's ExternalStorageProvider from
    // auto-appending extra extensions (e.g. `.txt`) to filenames like `notes.md` or `config.toml`.
    private const val SAF_GENERIC_FILE_MIME = "application/octet-stream"

    private val SKIPPED_DIRS = setOf(
        ".git",
        "node_modules",
        "target",
        ".gradle",
        "build",
        "dist",
        "__pycache__",
        ".venv",
        "venv",
        ".idea",
        ".obsidian/cache",
    )

    private data class DocEntry(
        val docId: String,
        val name: String,
        val isDir: Boolean,
        val sizeBytes: Long,
    )

    fun resolveTreeDisplayName(ctx: Context, treeUri: Uri): String? {
        try {
            val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
            val rootDocUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, rootDocId)
            ctx.contentResolver.query(
                rootDocUri,
                arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
                    if (idx >= 0) {
                        val name = cursor.getString(idx)?.trim()
                        if (!name.isNullOrEmpty()) return name
                    }
                }
            }
            val tail = rootDocId.substringAfterLast(':').substringAfterLast('/').trim()
            if (tail.isNotEmpty()) return tail
        } catch (err: Throwable) {
            Log.w(TAG, "resolveTreeDisplayName failed: ${err.message}")
        }
        return treeUri.lastPathSegment
            ?.substringAfterLast(':')
            ?.substringAfterLast('/')
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
    }

    fun listDir(ctx: Context, treeUriStr: String, relPath: String, maxDepth: Int): String {
        return try {
            val treeUri = Uri.parse(treeUriStr)
            val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
            val target = resolveRelativeDoc(ctx, treeUri, rootDocId, relPath)
                ?: return "ERR:Directory '$relPath' not found in Android folder."
            if (!target.isDir) {
                return "ERR:'$relPath' is a file, not a directory."
            }

            val depthCap = maxDepth.coerceIn(1, 5)
            val lines = mutableListOf<String>()
            var visited = 0

            fun walk(parentDocId: String, prefix: String, depth: Int) {
                if (depth > depthCap || visited >= MAX_WALK_NODES) return
                val children = listChildren(ctx, treeUri, parentDocId)
                    .sortedWith(compareBy<DocEntry> { !it.isDir }.thenBy { it.name.lowercase() })
                for (child in children) {
                    if (visited >= MAX_WALK_NODES) break
                    if (child.isDir && shouldSkipDir(child.name)) continue
                    visited++
                    val rel = if (prefix.isEmpty()) child.name else "$prefix/${child.name}"
                    if (child.isDir) {
                        lines.add("$rel/")
                        if (depth < depthCap) {
                            walk(child.docId, rel, depth + 1)
                        }
                    } else {
                        lines.add(rel)
                    }
                }
            }

            val basePrefix = normalizeRelPath(relPath)
            walk(target.docId, basePrefix, 1)
            if (lines.isEmpty()) {
                "(empty directory)"
            } else {
                lines.joinToString("\n")
            }
        } catch (err: Throwable) {
            "ERR:Failed to list Android folder: ${err.message ?: err.javaClass.simpleName}"
        }
    }

    fun findFiles(ctx: Context, treeUriStr: String, pattern: String, maxResults: Int): String {
        return try {
            val treeUri = Uri.parse(treeUriStr)
            val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
            val cap = maxResults.coerceIn(1, 300)
            val needle = pattern.trim()
            val matches = mutableListOf<String>()
            var visited = 0

            fun walk(parentDocId: String, prefix: String, depth: Int) {
                if (depth > MAX_WALK_DEPTH || visited >= MAX_WALK_NODES || matches.size >= cap) return
                val children = listChildren(ctx, treeUri, parentDocId)
                    .sortedBy { it.name.lowercase() }
                for (child in children) {
                    if (visited >= MAX_WALK_NODES || matches.size >= cap) break
                    if (child.isDir && shouldSkipDir(child.name)) continue
                    visited++
                    val rel = if (prefix.isEmpty()) child.name else "$prefix/${child.name}"
                    if (child.isDir) {
                        walk(child.docId, rel, depth + 1)
                    } else if (matchesPattern(rel, child.name, needle)) {
                        matches.add(rel)
                    }
                }
            }

            walk(rootDocId, "", 1)
            if (matches.isEmpty()) {
                "No files matched pattern '$needle'."
            } else {
                matches.joinToString("\n")
            }
        } catch (err: Throwable) {
            "ERR:Failed to search Android folder: ${err.message ?: err.javaClass.simpleName}"
        }
    }

    fun readFileBase64(ctx: Context, treeUriStr: String, relPath: String, maxBytes: Int): String {
        return try {
            val treeUri = Uri.parse(treeUriStr)
            val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
            val target = resolveRelativeDoc(ctx, treeUri, rootDocId, relPath)
                ?: return "ERR:File '$relPath' does not exist in Android folder."
            if (target.isDir) {
                return "ERR:'$relPath' is a directory, not a file."
            }
            val docUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, target.docId)
            val limit = maxBytes.coerceIn(1024, 2 * 1024 * 1024)
            val bytes = ctx.contentResolver.openInputStream(docUri)?.use { input ->
                val out = ByteArrayOutputStream()
                val buf = ByteArray(16 * 1024)
                var total = 0
                while (total < limit) {
                    val toRead = minOf(buf.size, limit - total)
                    val n = input.read(buf, 0, toRead)
                    if (n <= 0) break
                    out.write(buf, 0, n)
                    total += n
                }
                out.toByteArray()
            } ?: return "ERR:Unable to open '$relPath' from Android storage."

            "OK:" + Base64.encodeToString(bytes, Base64.NO_WRAP)
        } catch (err: Throwable) {
            "ERR:Failed to read '$relPath': ${err.message ?: err.javaClass.simpleName}"
        }
    }

    fun grepSearch(
        ctx: Context,
        treeUriStr: String,
        query: String,
        pathFilter: String,
        fileGlob: String,
        contextLines: Int,
        caseSensitive: Boolean,
        maxMatches: Int,
    ): String {
        return try {
            val trimmedQuery = query.trim()
            if (trimmedQuery.isEmpty()) {
                return "ERR:grep_search query cannot be empty."
            }
            val treeUri = Uri.parse(treeUriStr)
            val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
            val startEntry = if (pathFilter.isBlank() || pathFilter == ".") {
                DocEntry(rootDocId, "", true, 0L)
            } else {
                resolveRelativeDoc(ctx, treeUri, rootDocId, pathFilter)
                    ?: return "ERR:Path '$pathFilter' does not exist in Android folder."
            }

            val regex = try {
                val opts = if (caseSensitive) emptySet() else setOf(RegexOption.IGNORE_CASE)
                Regex(trimmedQuery, opts)
            } catch (_: Throwable) {
                val opts = if (caseSensitive) emptySet() else setOf(RegexOption.IGNORE_CASE)
                Regex(Regex.escape(trimmedQuery), opts)
            }

            val ctxRadius = contextLines.coerceIn(0, 5)
            val cap = maxMatches.coerceIn(1, 200)
            val results = mutableListOf<String>()
            var matchCount = 0
            var visited = 0

            fun searchFile(entry: DocEntry, relPath: String) {
                if (matchCount >= cap) return
                if (fileGlob.isNotBlank() && !matchesPattern(relPath, entry.name, fileGlob)) return
                if (entry.sizeBytes > MAX_GREP_FILE_BYTES) return

                val docUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, entry.docId)
                val raw = try {
                    ctx.contentResolver.openInputStream(docUri)?.use { input ->
                        val out = ByteArrayOutputStream()
                        val buf = ByteArray(16 * 1024)
                        var total = 0
                        while (total < MAX_GREP_FILE_BYTES) {
                            val toRead = minOf(buf.size, MAX_GREP_FILE_BYTES - total)
                            val n = input.read(buf, 0, toRead)
                            if (n <= 0) break
                            out.write(buf, 0, n)
                            total += n
                        }
                        out.toByteArray()
                    }
                } catch (_: Throwable) {
                    null
                } ?: return

                // Skip binary files
                val probeLen = minOf(raw.size, 2048)
                for (i in 0 until probeLen) {
                    if (raw[i] == 0.toByte()) return
                }

                val lines = raw.toString(Charsets.UTF_8).lines()
                for (i in lines.indices) {
                    if (matchCount >= cap) break
                    if (regex.containsMatchIn(lines[i])) {
                        matchCount++
                        val startIdx = maxOf(0, i - ctxRadius)
                        val endIdx = minOf(lines.lastIndex, i + ctxRadius)
                        for (j in startIdx..endIdx) {
                            val sep = if (j == i) ":" else "-"
                            val text = lines[j].take(400)
                            results.add("$relPath:${j + 1}$sep $text")
                        }
                    }
                }
            }

            fun walk(parentDocId: String, prefix: String, depth: Int) {
                if (depth > MAX_WALK_DEPTH || visited >= MAX_WALK_NODES || matchCount >= cap) return
                val children = listChildren(ctx, treeUri, parentDocId)
                    .sortedBy { it.name.lowercase() }
                for (child in children) {
                    if (visited >= MAX_WALK_NODES || matchCount >= cap) break
                    if (child.isDir && shouldSkipDir(child.name)) continue
                    visited++
                    val rel = if (prefix.isEmpty()) child.name else "$prefix/${child.name}"
                    if (child.isDir) {
                        walk(child.docId, rel, depth + 1)
                    } else {
                        searchFile(child, rel)
                    }
                }
            }

            val basePrefix = normalizeRelPath(pathFilter)
            if (!startEntry.isDir) {
                searchFile(startEntry, basePrefix.ifEmpty { startEntry.name })
            } else {
                walk(startEntry.docId, basePrefix, 1)
            }

            if (results.isEmpty()) {
                "No matches found for '$trimmedQuery'."
            } else {
                results.joinToString("\n")
            }
        } catch (err: Throwable) {
            "ERR:Failed to search Android folder: ${err.message ?: err.javaClass.simpleName}"
        }
    }

    fun writeFileBase64(
        ctx: Context,
        treeUriStr: String,
        relPath: String,
        contentBase64: String,
    ): String {
        return try {
            val treeUri = Uri.parse(treeUriStr)
            if (!hasPersistedWritePermission(ctx, treeUri)) {
                return "ERR:This Android folder only has read-only access. Re-add the folder to grant write permission."
            }
            val normalized = normalizeRelPath(relPath)
            if (normalized.isEmpty()) {
                return "ERR:Target file path cannot be empty."
            }
            val bytes = Base64.decode(contentBase64, Base64.DEFAULT)
            if (bytes.size > MAX_WRITE_FILE_BYTES) {
                return "ERR:File write exceeds Android SAF limit of $MAX_WRITE_FILE_BYTES bytes."
            }

            val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
            val segments = normalized.split('/')
            val fileName = segments.last()
            val parentSegments = segments.dropLast(1)
            val parentDocId = ensureDirectoryPath(ctx, treeUri, rootDocId, parentSegments)

            val existing = listChildren(ctx, treeUri, parentDocId).firstOrNull { it.name == fileName }
            val docUri = if (existing != null) {
                if (existing.isDir) {
                    return "ERR:'$relPath' is a directory, not a file."
                }
                DocumentsContract.buildDocumentUriUsingTree(treeUri, existing.docId)
            } else {
                val parentUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, parentDocId)
                DocumentsContract.createDocument(
                    ctx.contentResolver,
                    parentUri,
                    SAF_GENERIC_FILE_MIME,
                    fileName,
                ) ?: return "ERR:Unable to create '$relPath' in Android folder."
            }

            ctx.contentResolver.openOutputStream(docUri, "wt")?.use { out ->
                out.write(bytes)
                out.flush()
            } ?: return "ERR:Unable to open '$relPath' for writing in Android storage."

            "OK"
        } catch (err: Throwable) {
            "ERR:Failed to write '$relPath': ${err.message ?: err.javaClass.simpleName}"
        }
    }

    fun deleteFile(ctx: Context, treeUriStr: String, relPath: String): String {
        return try {
            val treeUri = Uri.parse(treeUriStr)
            if (!hasPersistedWritePermission(ctx, treeUri)) {
                return "ERR:This Android folder only has read-only access. Re-add the folder to grant write permission."
            }
            val normalized = normalizeRelPath(relPath)
            if (normalized.isEmpty()) {
                return "ERR:Cannot delete the Android workspace root folder."
            }
            val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
            val target = resolveRelativeDoc(ctx, treeUri, rootDocId, normalized)
                ?: return "ERR:File '$relPath' does not exist in Android folder."
            if (target.isDir) {
                return "ERR:'$relPath' is a directory; only files can be deleted."
            }
            val docUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, target.docId)
            val deleted = DocumentsContract.deleteDocument(ctx.contentResolver, docUri)
            if (!deleted) {
                return "ERR:Android storage refused to delete '$relPath'."
            }
            "OK"
        } catch (err: Throwable) {
            "ERR:Failed to delete '$relPath': ${err.message ?: err.javaClass.simpleName}"
        }
    }

    fun moveFile(
        ctx: Context,
        treeUriStr: String,
        srcRelPath: String,
        destRelPath: String,
    ): String {
        return try {
            val treeUri = Uri.parse(treeUriStr)
            if (!hasPersistedWritePermission(ctx, treeUri)) {
                return "ERR:This Android folder only has read-only access. Re-add the folder to grant write permission."
            }
            val srcNorm = normalizeRelPath(srcRelPath)
            val destNorm = normalizeRelPath(destRelPath)
            if (srcNorm.isEmpty() || destNorm.isEmpty()) {
                return "ERR:Source and destination paths must be non-empty relative file paths."
            }
            if (srcNorm == destNorm) {
                return "OK"
            }

            val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
            val srcSegments = srcNorm.split('/')
            val srcParentRel = srcSegments.dropLast(1).joinToString("/")
            val srcParent = resolveRelativeDoc(ctx, treeUri, rootDocId, srcParentRel)
                ?: return "ERR:Source file '$srcRelPath' does not exist in Android folder."
            val srcEntry = listChildren(ctx, treeUri, srcParent.docId)
                .firstOrNull { it.name == srcSegments.last() }
                ?: return "ERR:Source file '$srcRelPath' does not exist in Android folder."
            if (srcEntry.isDir) {
                return "ERR:'$srcRelPath' is a directory; only files can be moved."
            }

            val destSegments = destNorm.split('/')
            val destName = destSegments.last()
            val destParentDocId = ensureDirectoryPath(
                ctx,
                treeUri,
                rootDocId,
                destSegments.dropLast(1),
            )

            val existingDest = listChildren(ctx, treeUri, destParentDocId)
                .firstOrNull { it.name == destName }
            if (existingDest != null) {
                if (existingDest.isDir) {
                    return "ERR:Destination '$destRelPath' is an existing directory."
                }
                val existingUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, existingDest.docId)
                DocumentsContract.deleteDocument(ctx.contentResolver, existingUri)
            }

            val srcDocUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, srcEntry.docId)
            if (srcParent.docId == destParentDocId) {
                DocumentsContract.renameDocument(ctx.contentResolver, srcDocUri, destName)
                    ?: return "ERR:Android storage refused to rename '$srcRelPath' to '$destRelPath'."
                return "OK"
            }

            // Cross-directory move: try DocumentsContract.moveDocument first, then fall back to
            // copy + delete for providers that do not support FLAG_SUPPORTS_MOVE.
            val srcParentUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, srcParent.docId)
            val destParentUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, destParentDocId)
            val movedUri = try {
                DocumentsContract.moveDocument(
                    ctx.contentResolver,
                    srcDocUri,
                    srcParentUri,
                    destParentUri,
                )
            } catch (_: Throwable) {
                null
            }
            if (movedUri != null) {
                if (srcEntry.name != destName) {
                    DocumentsContract.renameDocument(ctx.contentResolver, movedUri, destName)
                        ?: return "ERR:Moved '$srcRelPath' but failed to rename to '$destName'."
                }
                return "OK"
            }

            // Copy + delete fallback
            val bytes = ctx.contentResolver.openInputStream(srcDocUri)?.use { input ->
                val out = ByteArrayOutputStream()
                val buf = ByteArray(16 * 1024)
                var total = 0
                while (true) {
                    val n = input.read(buf)
                    if (n <= 0) break
                    total += n
                    if (total > MAX_WRITE_FILE_BYTES) {
                        return "ERR:Cannot move '$srcRelPath': exceeds Android SAF copy limit of $MAX_WRITE_FILE_BYTES bytes."
                    }
                    out.write(buf, 0, n)
                }
                out.toByteArray()
            } ?: return "ERR:Unable to read '$srcRelPath' for move."

            val createdUri = DocumentsContract.createDocument(
                ctx.contentResolver,
                destParentUri,
                SAF_GENERIC_FILE_MIME,
                destName,
            ) ?: return "ERR:Unable to create destination '$destRelPath'."

            ctx.contentResolver.openOutputStream(createdUri, "wt")?.use { out ->
                out.write(bytes)
                out.flush()
            } ?: return "ERR:Unable to write destination '$destRelPath'."

            DocumentsContract.deleteDocument(ctx.contentResolver, srcDocUri)
            "OK"
        } catch (err: Throwable) {
            "ERR:Failed to move '$srcRelPath' to '$destRelPath': ${err.message ?: err.javaClass.simpleName}"
        }
    }

    private fun hasPersistedWritePermission(ctx: Context, treeUri: Uri): Boolean {
        return ctx.contentResolver.persistedUriPermissions.any { perm ->
            perm.uri == treeUri && perm.isWritePermission
        }
    }

    private fun ensureDirectoryPath(
        ctx: Context,
        treeUri: Uri,
        rootDocId: String,
        dirSegments: List<String>,
    ): String {
        var currentDocId = rootDocId
        for (segment in dirSegments) {
            val existing = listChildren(ctx, treeUri, currentDocId).firstOrNull { it.name == segment }
            currentDocId = if (existing != null) {
                if (!existing.isDir) {
                    throw IllegalArgumentException("'$segment' already exists as a file, not a directory")
                }
                existing.docId
            } else {
                val parentUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, currentDocId)
                val createdUri = DocumentsContract.createDocument(
                    ctx.contentResolver,
                    parentUri,
                    DocumentsContract.Document.MIME_TYPE_DIR,
                    segment,
                ) ?: throw IllegalStateException("Unable to create directory '$segment'")
                DocumentsContract.getDocumentId(createdUri)
            }
        }
        return currentDocId
    }

    private fun normalizeRelPath(relPath: String): String {
        val cleaned = relPath.trim().replace('\\', '/').trim('/')
        if (cleaned.isEmpty() || cleaned == ".") return ""
        val parts = cleaned.split('/').filter { it.isNotEmpty() && it != "." }
        for (p in parts) {
            if (p == "..") {
                throw IllegalArgumentException("path traversal ('..') is not allowed")
            }
        }
        return parts.joinToString("/")
    }

    private fun resolveRelativeDoc(
        ctx: Context,
        treeUri: Uri,
        rootDocId: String,
        relPath: String,
    ): DocEntry? {
        val normalized = normalizeRelPath(relPath)
        if (normalized.isEmpty()) {
            return DocEntry(rootDocId, "", true, 0L)
        }
        var current = DocEntry(rootDocId, "", true, 0L)
        for (segment in normalized.split('/')) {
            if (!current.isDir) return null
            val child = listChildren(ctx, treeUri, current.docId)
                .firstOrNull { it.name == segment }
                ?: return null
            current = child
        }
        return current
    }

    private fun listChildren(ctx: Context, treeUri: Uri, parentDocId: String): List<DocEntry> {
        val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, parentDocId)
        val projection = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE,
        )
        val out = mutableListOf<DocEntry>()
        ctx.contentResolver.query(childrenUri, projection, null, null, null)?.use { cursor ->
            val idIdx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_DOCUMENT_ID)
            val nameIdx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
            val mimeIdx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_MIME_TYPE)
            val sizeIdx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_SIZE)
            while (cursor.moveToNext()) {
                val docId = if (idIdx >= 0) cursor.getString(idIdx) else null
                val name = if (nameIdx >= 0) cursor.getString(nameIdx) else null
                val mime = if (mimeIdx >= 0) cursor.getString(mimeIdx) else null
                val size = if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) cursor.getLong(sizeIdx) else 0L
                if (!docId.isNullOrEmpty() && !name.isNullOrEmpty()) {
                    out.add(
                        DocEntry(
                            docId = docId,
                            name = name,
                            isDir = mime == DocumentsContract.Document.MIME_TYPE_DIR,
                            sizeBytes = size,
                        )
                    )
                }
            }
        }
        return out
    }

    private fun shouldSkipDir(name: String): Boolean {
        return name in SKIPPED_DIRS
    }

    private fun matchesPattern(relPath: String, fileName: String, pattern: String): Boolean {
        if (pattern.isEmpty() || pattern == "*" || pattern == "**/*") return true
        val lowerRel = relPath.lowercase()
        val lowerName = fileName.lowercase()
        val lowerPat = pattern.lowercase()
        if (!lowerPat.contains('*') && !lowerPat.contains('?')) {
            return lowerRel.contains(lowerPat) || lowerName.contains(lowerPat)
        }
        val target = if (lowerPat.contains('/')) lowerRel else lowerName
        return globMatches(lowerPat, target)
    }

    private fun globMatches(pattern: String, text: String): Boolean {
        var pi = 0
        var ti = 0
        var starIdx = -1
        var matchIdx = 0
        while (ti < text.length) {
            if (pi < pattern.length && (pattern[pi] == '?' || pattern[pi] == text[ti])) {
                pi++
                ti++
            } else if (pi < pattern.length && pattern[pi] == '*') {
                starIdx = pi
                matchIdx = ti
                pi++
            } else if (starIdx != -1) {
                pi = starIdx + 1
                matchIdx++
                ti = matchIdx
            } else {
                return false
            }
        }
        while (pi < pattern.length && pattern[pi] == '*') {
            pi++
        }
        return pi == pattern.length
    }
}
