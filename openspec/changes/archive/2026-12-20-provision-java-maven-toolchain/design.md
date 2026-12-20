# Design

## Choice

Add Debian trixie packages `openjdk-21-jdk-headless` and `maven` to the runtime
stage's apt install list. Debian trixie provides OpenJDK 21.0.13 and Maven
3.9.9, satisfying the ticket's Java 17+ and Maven 3.9+ prerequisites.

`--no-install-recommends` keeps the image lean; the headless JDK provides
`java` and `javac` without GUI libraries. The same `RUN` layer executes
`java -version`, `javac -version`, and `mvn -version` as build-time proof that
the binaries resolve on `PATH`.

## Why not install at runtime

The ticket design requires verifying the toolchain before scaffolding and
stopping rather than improvising environment-specific setup. Shipping the
toolchain in the image makes it available to every role session consistently,
and avoids runtime network or root-install steps inside project sessions.
