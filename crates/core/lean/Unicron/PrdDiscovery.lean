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
  deriving DecidableEq, Repr

structure SourceDoc where
  id : String
  filename : String
  format : SourceFormat
  sha256 : String
  deriving DecidableEq, Repr

structure DocumentIntent where
  id : String
  sourceId : String
  locator : String
  statement : String
  deriving DecidableEq, Repr

structure IdeaIntent where
  id : String
  title : String
  intent : String
  covers : List String
  acceptance : List String
  deriving DecidableEq, Repr

structure Evidence where
  discoveryId : String
  sources : List SourceDoc
  documentIntents : List DocumentIntent
  ideas : List IdeaIntent
  deriving DecidableEq, Repr

def countOccurrences (ids : List String) (target : String) : Nat :=
  ids.foldl (fun count id => if id == target then count + 1 else count) 0

def Evidence.ideaCovers (e : Evidence) (target : String) : Bool :=
  e.ideas.any (fun idea => idea.covers.any (fun id => id == target))

def Evidence.allDocumentIntentsCovered (e : Evidence) : Bool :=
  e.documentIntents.all (fun intent => e.ideaCovers intent.id)

def Evidence.allDocumentIntentsCoveredExactlyOnce (e : Evidence) : Bool :=
  let covered := e.ideas.flatMap (fun idea => idea.covers)
  e.documentIntents.all (fun intent => countOccurrences covered intent.id == 1)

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
