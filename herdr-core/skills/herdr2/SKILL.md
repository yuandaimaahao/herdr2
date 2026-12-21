---
name: herdr2
description: "Use h2 and the Herdr2 Skill to coordinate native CLI sessions through durable messages, events and versioned Pair tasks."
---

<!-- skill-meta
skill_version: "2.1.0"
min_core_version: "2.1.0"
core_capabilities: ["message", "task", "artifact", "pair", "communication", "conversation_view", "terminal_view"]
-->

Herdr2 provides a CLI control plane. Run `h2 --skill` for the full manual.

Use `h2 message send`, `h2 message read`, `h2 message wait` and `h2 task`
commands for structured communication. Include an idempotency key for retries,
read events with `--after`, and inspect `unknown` or `recovery_required`
receipts before repeating work. Pair workers report acknowledgement, progress,
questions, blocking reasons and completion through the same CLI protocol.
