Feature: Project isolation runtime behavior
  The board, runtime work gates, and reconcile loop stay inside the active
  project context.

  Scenario: Unbound board hides stored tickets and lists projects
    Given an unbound instance with a projects root containing project "alpha"
    And a stored ticket stamped to project "alpha"
    When the board is read
    Then the board reports no active project and no tickets
    And the board lists project "alpha"

  Scenario: Creating a second project isolates the first project's tickets
    Given an unbound instance with a projects root
    And project "alpha" created through the factory with a ticket
    When project "beta" is created through the factory
    Then the active project is "beta"
    And the board shows none of project "alpha"'s tickets
    And reading project "alpha"'s ticket is refused with wrong_project

  Scenario: Activating an existing project persists it and restores its stories
    Given an unbound instance with a projects root
    And project "alpha" with a ticket exists, then project "beta" becomes active
    When the operator activates project "alpha"
    Then project "alpha" is persisted and live as the active project
    And the board shows project "alpha"'s ticket

  Scenario: Activation bootstrap failure leaves the active project unchanged
    Given an unbound instance with a projects root
    And project "alpha" is the active project
    And project "beta" exists on disk but its bootstrap fails
    When the operator activates project "beta" through the factory
    Then activation is refused with project_bootstrap
    And the active and persisted projects remain "alpha"
    When the bootstrap failure is cleared and activation is retried
    Then project "beta" becomes the active and persisted project

  Scenario: A legacy unstamped ticket belongs to the boot project
    Given an instance booted bound to project "alpha" with a legacy ticket
    When project "beta" becomes active
    Then the legacy ticket is hidden and refused with wrong_project
    When project "alpha" becomes active again
    Then the legacy ticket reads the proposal from boot project "alpha"

  Scenario: Non-active project trigger is refused by the work gate
    Given project "alpha" has a ticket and project "beta" is active
    When the work gate checks the ticket from project "alpha"
    Then the step is refused with wrong_project naming both projects
    And no bootstrap work runs and no session opens

  Scenario: Reconcile skips other projects' tickets
    Given project "alpha" has a non-terminal ticket and project "beta" is active
    When the reconciler runs
    Then no trigger is derived for project "alpha"'s ticket
    And no bootstrap work runs for project "alpha"

  Scenario: Active project ticket work addresses its own project
    Given project "alpha" has a ticket and project "beta" is active
    And a ticket exists in active project "beta"
    When the active ticket's agent session is opened
    And the reconciler runs
    Then a trigger is derived for project "beta"'s ticket
    And the session request addresses project "beta"'s directory

  Scenario: Reactivated project resumes reconcile work
    Given project "alpha" has a non-terminal ticket and reconcile ran while project "beta" was active
    When the operator activates project "alpha" again and reconcile runs
    Then a trigger is derived for project "alpha"'s ticket and it addresses project "alpha"
