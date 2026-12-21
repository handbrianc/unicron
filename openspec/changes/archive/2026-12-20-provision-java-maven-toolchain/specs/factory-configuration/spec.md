# factory-configuration Delta

## ADDED Requirements

### Requirement: Compose image ships the Java toolchain

The Compose runtime image SHALL provide a Java 17+ JDK (`java`, `javac`) and
Maven 3.9+ on `PATH`, verified at image build time, so Java factory projects
can compile and test inside the app container.

#### Scenario: Java toolchain is available in the app container
- **WHEN** the Compose app image is built
- **THEN** the build verifies `java`, `javac`, and `mvn` report Java 17+ and Maven 3.9+, and factory agents can run them without installing packages at runtime
