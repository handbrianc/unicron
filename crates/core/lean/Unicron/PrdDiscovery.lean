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
  statementId : Nat
  deriving DecidableEq

structure IdeaIntent where
  id : String
  title : String
  intent : String
  covers : List String
  coverIndexes : List Nat
  coverStatementIds : List Nat
  statementId : Nat
  acceptance : List String
  deriving DecidableEq

structure Evidence where
  discoveryId : String
  sources : List SourceDoc
  documentIntents : List DocumentIntent
  ideas : List IdeaIntent
  deriving DecidableEq

-- The evidence generator resolves cover ids to document-intent indexes and
-- records the covered statements once, so kernel checking is linear in the
-- number of covers instead of quadratic string scans.
def pow2 (idx : Nat) : Nat := Nat.pow 2 idx

def testBit (mask idx : Nat) : Bool :=
  (mask / pow2 idx) % 2 == 1

def fullCoverageMask (n : Nat) : Nat :=
  Nat.pow 2 n - 1

def addCoverBit (mask idx : Nat) : Nat :=
  if testBit mask idx then
    mask
  else
    mask + pow2 idx

def scanCoverMask (n : Nat) (duplicates : Bool) (mask : Nat) (idx : Nat) : Nat × Bool :=
  if idx >= n then
    (mask, false)
  else
    let already := testBit mask idx
    (addCoverBit mask idx, duplicates && !already)

def scanIdeaCovers (n : Nat) (acc : Nat × Bool) (idea : IdeaIntent) : Nat × Bool :=
  idea.coverIndexes.foldl
    (fun state idx => scanCoverMask n state.2 state.1 idx)
    acc

def coverageScan (e : Evidence) : Nat × Bool :=
  e.ideas.foldl (scanIdeaCovers e.documentIntents.length) (0, true)

def unionIdeaCovers (n : Nat) (mask : Nat) (idea : IdeaIntent) : Nat :=
  idea.coverIndexes.foldl
    (fun union idx => if idx < n then addCoverBit union idx else union)
    mask

def coverageUnion (e : Evidence) : Nat :=
  e.ideas.foldl (unionIdeaCovers e.documentIntents.length) 0

def Evidence.allDocumentIntentsCovered (e : Evidence) : Bool :=
  coverageUnion e == fullCoverageMask e.documentIntents.length

def Evidence.allDocumentIntentsCoveredExactlyOnce (e : Evidence) : Bool :=
  let result := coverageScan e
  result.2 && result.1 == fullCoverageMask e.documentIntents.length

def Evidence.allCoversKnown (e : Evidence) : Bool :=
  e.ideas.all (fun idea => idea.coverIndexes.all (fun idx => idx < e.documentIntents.length))

def Evidence.allIdeasAtomicNonempty (e : Evidence) : Bool :=
  e.ideas.all (fun idea =>
    !idea.covers.isEmpty &&
    !idea.coverIndexes.isEmpty &&
    idea.intent != "" &&
    idea.title != "")

def getDocumentIntent? (docs : List DocumentIntent) : Nat → Option DocumentIntent
  | 0 =>
      match docs with
      | [] => none
      | doc :: _ => some doc
  | idx + 1 =>
      match docs with
      | [] => none
      | _ :: rest => getDocumentIntent? rest idx

def coversMatchDocuments
    (docs : List DocumentIntent) (intent : String) (statementId : Nat) :
    List Nat → List String → List Nat → Bool
  | [], [], [] => true
  | idx :: idxs, cover :: covers, coverStatementId :: coverStatementIds =>
      match getDocumentIntent? docs idx with
      | some doc =>
          doc.id == cover &&
          doc.statement == intent &&
          doc.statementId == coverStatementId &&
          coverStatementId == statementId &&
          coversMatchDocuments docs intent statementId idxs covers coverStatementIds
      | none => false
  | _, _, _ => false

def Evidence.allIdeaIntentsMatchDocuments (e : Evidence) : Bool :=
  e.ideas.all (fun idea =>
    !idea.coverIndexes.isEmpty &&
    idea.statementId != 0 &&
    coversMatchDocuments e.documentIntents idea.intent idea.statementId
      idea.coverIndexes idea.covers idea.coverStatementIds)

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
