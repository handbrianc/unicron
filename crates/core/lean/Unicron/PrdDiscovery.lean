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

-- Canonical statement keys are emitted as injective sentinel-prefixed hex `Nat`
-- literals (empty key is 0) rather than `String`s. Lean 4.37's kernel `String`
-- equality reduces through `ByteArray` one byte at a time and becomes
-- superlinear on long keys; numeric equality keeps the proof exact and linear.
structure DocumentIntent where
  id : String
  sourceId : String
  locator : String
  statement : String
  statementId : Nat
  statementKey : Nat
  deriving DecidableEq

structure IdeaIntent where
  id : String
  title : String
  intent : String
  covers : List String
  coverIndexes : List Nat
  coverStatementIds : List Nat
  statementId : Nat
  intentKey : Nat
  acceptance : List String
  deriving DecidableEq

structure Evidence where
  discoveryId : String
  sources : List SourceDoc
  documentIntents : List DocumentIntent
  ideas : List IdeaIntent
  deriving DecidableEq

-- The evidence generator resolves cover ids to document-intent indexes, groups
-- document intents by idea cover order, and records both statement ids and the
-- canonical statement keys. A single traversal over documents and resolved
-- covers therefore checks the cover-id, canonical-key, and statement-id
-- bindings linearly, so matching numeric ids cannot substitute for matching
-- statement strings.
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
    idea.intentKey != 0 &&
    idea.title != "")

structure CoverScan where
  rest : List DocumentIntent
  nextIndex : Nat
  ok : Bool

def scanCoverBindings
    (statementId : Nat) (ideaStatementKey : Nat) (startIndex : Nat) :
    List DocumentIntent → List Nat → List String → List Nat → CoverScan
  | docs, [], [], [] =>
      { rest := docs, nextIndex := startIndex, ok := true }
  | doc :: restDocs, idx :: idxs, cover :: covers, coverStatementId :: coverStatementIds =>
      if idx != startIndex then
        { rest := doc :: restDocs, nextIndex := startIndex, ok := false }
      else
        let next := scanCoverBindings statementId ideaStatementKey (startIndex + 1) restDocs
          idxs covers coverStatementIds
        let matches :=
          doc.id == cover &&
          doc.statementKey == ideaStatementKey &&
          doc.statementId == coverStatementId &&
          coverStatementId == statementId
        { next with ok := matches && next.ok }
  | docs, _, _, _ =>
      { rest := docs, nextIndex := startIndex, ok := false }

def checkIdeaCovers
    (docs : List DocumentIntent) (startIndex : Nat) (idea : IdeaIntent) : CoverScan :=
  if idea.coverIndexes.isEmpty || idea.statementId == 0 || idea.intentKey == 0 then
    { rest := docs, nextIndex := startIndex, ok := false }
  else
    scanCoverBindings idea.statementId idea.intentKey startIndex docs
      idea.coverIndexes idea.covers idea.coverStatementIds

def ideasMatchDocuments
    (docs : List DocumentIntent) (startIndex : Nat) :
    List IdeaIntent → Bool
  | [] => true
  | idea :: restIdeas =>
      let scan := checkIdeaCovers docs startIndex idea
      scan.ok && ideasMatchDocuments scan.rest scan.nextIndex restIdeas

def Evidence.allIdeaIntentsMatchDocuments (e : Evidence) : Bool :=
  ideasMatchDocuments e.documentIntents 0 e.ideas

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
