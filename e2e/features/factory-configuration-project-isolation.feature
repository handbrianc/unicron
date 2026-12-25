Feature: Factory project listing and activation isolation
  Existing projects on the projects root can be listed and activated, and a
  failed activation leaves the active project untouched.

  Scenario: Existing projects are listed
    Given valid project folders "alpha" and "beta" on the projects root
    And an invalid project folder, a pending creation folder, and a stray file on the projects root
    When the board data and the project listing API are read
    Then both list only the valid project folders sorted by name
    And each listed project path is under the projects root

  Scenario: Activating a missing project is refused without changing the active project
    Given the operator is on the factory project
    When the operator activates the missing project "missing" through the project API
    Then activation is refused with project_not_found
    And the active project remains the factory project
