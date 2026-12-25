Feature: Kanban board project isolation
  The board shows only the active project's stories and lets the operator switch
  between independent project contexts.

  Scenario: The board shows only the active project's stories and switches between existing projects
    Given two existing projects "alpha" and "beta" on the projects root
    When the operator activates "alpha" in the board project strip
    Then the board path names the "alpha" project
    And the board shows no stories from another project
    When the operator creates a ticket titled "Alpha story" in the active project
    Then "Alpha story" appears only on the "alpha" board
    And the ticket's OpenSpec change directory exists under the "alpha" project
    When the operator activates "beta" in the board project strip
    Then the board path names the "beta" project
    And the board shows no stories from another project
    When the operator creates a ticket titled "Beta story" in the active project
    Then "Beta story" appears only on the "beta" board
    When the operator activates "alpha" in the board project strip
    Then the board shows "Alpha story" and not "Beta story"
    And the board data lists the existing projects with their names and paths
