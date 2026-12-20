# Proposal

## Why

The `Create HelloWorld` ticket asks for a Java CLI and its approved design
requires Java 17+ and Maven 3.9+. The Compose app image ships Node, npm, and
Lean but no JDK or Maven, so the implementer correctly stopped at the
toolchain prerequisite three times and the ticket escalated as a repeatedly
failing loop.

## What Changes

- Install OpenJDK 21 (headless JDK) and Maven in the Compose runtime image,
  with build-time version checks so the image fails to build if the toolchain
  is missing.
- Document the shipped Java/Maven toolchain in the README's Compose image
  notes.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `factory-configuration`: the Compose image ships the Java 17+ JDK and Maven
  3.9+ toolchain required by Java factory projects.

## Impact

- `Dockerfile` runtime stage and `README.md`; no application code or database
  migration changes.
