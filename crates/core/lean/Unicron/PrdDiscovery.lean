namespace Unicron.PrdDiscovery

inductive SourceFormat where
  | markdown
  | pdf
  | word
  | powerpoint
  | excel
  | drawio
  | web
  | xml
  deriving DecidableEq

structure SourceDoc where
  id : String
  filename : String
  format : SourceFormat
  sha256 : String
  deriving DecidableEq

structure DocumentIntent where
  id : String
  sourceId : String
  locator : String
  statement : String
  deriving DecidableEq

structure IdeaIntent where
  id : String
  title : String
  intent : String
  covers : List String
  acceptance : List String
  deriving DecidableEq

structure Evidence where
  discoveryId : String
  sources : List SourceDoc
  documentIntents : List DocumentIntent
  ideas : List IdeaIntent
  deriving DecidableEq

def countOccurrences (ids : List String) (target : String) : Nat :=
  ids.foldl (fun count id => if id == target then count + 1 else count) 0

def Evidence.ideaCovers (e : Evidence) (target : String) : Bool :=
  e.ideas.any (fun idea => idea.covers.any (fun id => id == target))

def Evidence.allDocumentIntentsCovered (e : Evidence) : Bool :=
  e.documentIntents.all (fun intent => e.ideaCovers intent.id)

-- Count with `foldl` rather than `flatMap` so the embedded library stays within
-- the minimal `Init.Data.List.Basic` closure (no `Init.Data.List.Impl` needed).
def countIdeaCovers (ideas : List IdeaIntent) (target : String) : Nat :=
  ideas.foldl (fun count idea => count + countOccurrences idea.covers target) 0

def Evidence.allDocumentIntentsCoveredExactlyOnce (e : Evidence) : Bool :=
  e.documentIntents.all (fun intent => countIdeaCovers e.ideas intent.id == 1)

def Evidence.allCoversKnown (e : Evidence) : Bool :=
  e.ideas.all (fun idea =>
    idea.covers.all (fun id =>
      e.documentIntents.any (fun intent => intent.id == id)))

def Evidence.allIdeasAtomicNonempty (e : Evidence) : Bool :=
  e.ideas.all (fun idea =>
    !idea.covers.isEmpty && idea.intent != "" && idea.title != "")

def Evidence.allIdeaIntentsMatchDocuments (e : Evidence) : Bool :=
  e.ideas.all (fun idea =>
    idea.covers.all (fun id =>
      match e.documentIntents.find? (fun intent => intent.id == id) with
      | some intent => intent.statement == idea.intent && intent.statement != ""
      | none => false))

def Evidence.proofHolds (e : Evidence) : Bool :=
  e.allDocumentIntentsCovered &&
  e.allDocumentIntentsCoveredExactlyOnce &&
  e.allCoversKnown &&
  e.allIdeasAtomicNonempty &&
  e.allIdeaIntentsMatchDocuments

inductive PrdClaim where
  | coverageComplete
  | allIntentsCovered
  | allIntentsCoveredExactlyOnce
  | allCoversKnown
  | allIdeasAtomicNonempty
  | allIdeaIntentsMatchDocuments

end Unicron.PrdDiscovery
