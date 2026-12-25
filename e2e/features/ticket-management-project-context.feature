Feature: Ticket project context isolation
  Every ticket belongs to one project and its documents, reads, and mutations
  stay inside that project.

  Scenario: Change ids are reserved independently per project
    Given two existing projects "alpha" and "beta" on the projects root
    When each project creates a ticket titled "Shared idea" with no explicit change id
    Then each project reserves the change id "shared-idea" in its own OpenSpec changes directory
    And neither project's ticket link is affected by the other project

  Scenario: A ticket's change directory stays in its own project
    Given two existing projects "alpha" and "beta" on the projects root
    And the "alpha" project holds a change "solo-change" whose proposal says "from alpha"
    And the "beta" project holds a change "solo-change" whose proposal says "from beta"
    When the operator activates "alpha" in the board project strip
    And the operator creates a ticket linked to change "solo-change"
    Then the ticket detail proposal reads "from alpha"
    When the operator activates "beta" in the board project strip
    Then reading that ticket's detail is refused with wrong_project
    And the "alpha" ticket does not appear on the "beta" board
    When the operator activates "alpha" in the board project strip
    Then the ticket detail proposal reads "from alpha" and not "from beta"

  Scenario: Cross-project ticket mutations are refused without changing the ticket
    Given two existing projects "alpha" and "beta" on the projects root
    When the operator activates "alpha" in the board project strip
    And a ticket exists in the active project titled "Alpha work"
    When the operator activates "beta" in the board project strip
    Then every ticket mutation and read entry point is refused with wrong_project
    When the operator activates "alpha" in the board project strip
    Then the ticket remains unchanged
