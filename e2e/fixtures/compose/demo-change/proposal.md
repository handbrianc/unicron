# Compose demo change (full-flow E2E)

A small, self-contained OpenSpec change used by the Compose full-flow E2E
(task 8.1): the ticket it creates travels the whole factory — proposal
review, the Definition of Ready, an implementer loop, and the Definition of
Done — on the real Postgres + NATS stack with the stub OpenCode.

No production behavior is specified: the change exists so a ticket has a
proposal, a checklist, a design, a runnable verification plan, and repository
evidence artifacts (repeatable test code and saved suite/artifact logs) to
drive the Definition-of-Ready and Definition-of-Done gates, including the
post-Done project lifecycle.
