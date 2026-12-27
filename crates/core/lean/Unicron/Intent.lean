namespace Unicron.Intent

inductive ArtifactKind where
  | proposal
  | builtCode
  | testCode
  deriving DecidableEq

structure Binding where
  path : String
  kind : ArtifactKind
  sha256 : String
  deriving DecidableEq

structure SuiteResult where
  name : String
  passed : Bool
  summary : String
  deriving DecidableEq

structure Evidence where
  changeId : String
  proposalSha256 : String
  bindings : List Binding
  suites : List SuiteResult
  deriving DecidableEq

def Evidence.hasBinding (e : Evidence) (path : String) (kind : ArtifactKind) (sha256 : String) : Bool :=
  e.bindings.any (fun b => b.path == path && b.kind == kind && b.sha256 == sha256)

def Evidence.hasPassingSuite (e : Evidence) (name : String) : Bool :=
  e.suites.any (fun s => s.name == name && s.passed == true)

structure Claim where
  id : String
  outcomeId : String
  statement : String
  proposition : Evidence → Bool

def Claim.holds (c : Claim) (e : Evidence) : Prop :=
  c.proposition e = true

instance (c : Claim) (e : Evidence) : Decidable (c.holds e) :=
  inferInstanceAs (Decidable (c.proposition e = true))

end Unicron.Intent
