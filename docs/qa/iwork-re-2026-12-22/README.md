# Apple iWork 14.5 binary deep dive, 2026-12-22

Documentation-only reverse-engineering record for the installed Apple iWork
applications on this Mac. It records static evidence about the shipped
binaries that Loom's UI comparison work uses as reference material. It is not
a Loom acceptance run and changes no application or workflow status.

- No iWork application was launched.
- Nothing under `/Applications` was modified.
- Only the arm64 slice of each universal binary was analyzed.

## Targets

| App | Bundle identifier | Version | Universal binary SHA-256 (arm64 slice) |
|---|---|---|---|
| Pages | `com.apple.iWork.Pages` | 14.5 (7045.0.17) | `d09f1af1b8c9e53d27c0001dc24150c0a5c100a42348df3a82df9daed42c5232` (`519cc125ae9445547d30a1f52b59ae22193dcd7a9cc977cb67d10d6f309ae581` arm64) |
| Numbers | `com.apple.iWork.Numbers` | 14.5 (7045.0.17) | `51977d93d2b6d6c2f89458fae8f14d4983054096cbdf16446d2113cb591dd0cb` (`88824943794745c01cb0f34f9e5ff26030f12b9a2d9253791f929a1de1855bae` arm64) |
| Keynote | `com.apple.iWork.Keynote` | 14.5 (7045.0.17) | `948dbd5f7a6a4419935970690ae0aa237db0d9881eb6a6bcc73d916c76aa3c7b` (`ae721366492455c10dd9ce9176ef01d6535b286e102f85813186739cc3e92db8` arm64) |

All three are signed by Apple (Team ID `74J34U3R6X`), run with the hardened
runtime and the App Sandbox (`com.apple.security.app-sandbox`), and are
universal x86_64 + arm64 Mach-O executables.

## Method

Static analysis only, with shell tooling (`file`, `otool`, `nm`, `strings`,
`codesign`, `PlistBuddy`, `plutil`, `shasum`, `unzip`) plus three Ghidra
sessions driven through GhidraMCP.

Ghidra 12.1.4 (`~/Applications/ghidra_12.1.4_PUBLIC`) with the installed
GhidraMCP 12.1.4 extension (`~/Library/ghidra/ghidra_12.1.4_PUBLIC/Extensions/GhidraMCP`)
was not running as a GUI. The extension's own `BackendHttpServer` and
`GhidraAnalysisService` were started inside headless sessions from a Ghidra
script that implements `ProgramProvider` against the current program and
keeps the session alive, so the standard GhidraMCP tool surface
(decompile, xrefs, call graph, class/function/string listings) works
unchanged. Sessions:

| Program | Functions | External functions | Memory size | Image base |
|---|---|---|---|---|
| `Pages.arm64` (main binary) | 102,823 | 4,842 | 23,099,088 B | `0x100000000` |
| `TSPersistence.arm64` (shared framework) | 20,290 | 824 | 5,752,696 B | `0x0` |
| `TSApplication.arm64` (shared UI framework) | 84,408 | 7,664 | 19,103,024 B | `0x0` |

Intermediate artifacts (arm64 slices, logs, helper scripts
`iwa_dump.py`, `iwa_layout.py`, `pb_desc.py`, `StartMcpServer.java`,
Ghidra projects) were kept outside the repository in the session temp
directory `/private/var/folders/0x/.../T/opencode/iwork`; those paths are
ephemeral. Everything needed to reproduce is the commands in this record.

## Application architecture

Each app is a thin app-specific layer plus a shared embedded engine. All
three bundles ship the same 17 `TS*` frameworks:

`TSKit, TSApplication, TSPersistence, TSText, TSTables, TSCharts, TSDrawables, TSStyles, TSUtility, TSCollaborationKit, TSAccessibility, TSContentLanguage, TSCoreSOS, TSCalculationEngine, EquationKit, AppAnalytics` (plus `AppleMediaServicesKit`).

Keynote additionally ships `KNAnimation.framework` (12 Objective-C classes).
The framework builds are identical across the three apps (same sizes and
class counts, e.g. `TSApplication` 16 MB / 6,202 classes,
`TSPersistence` 4.7 MB / 758 classes, `TSTables` 22 MB / 4,154 classes,
`TSP` 4.7 MB). Each app also ships a `*NotificationServiceExtension.appex`
and the shared `com.apple.iWork.ExternalResourceAccessor.xpc`; Pages alone
ships `EndNoteShim.xpc`.

The three main binaries are stripped: `nm` reports exactly one defined
symbol (`__mh_execute_header`) and thousands of undefined imports
(Pages: 3,537). Class structure survives only as runtime metadata
(`__objc_classlist`, `__objc_classname`, Swift 5 sections), which is why
Ghidra's metadata-driven analysis was used.

| App | App class prefix | Defined ObjC classes | Swift nominal types |
|---|---|---|---|
| Pages | `TP` (370 names) | 3,022 | 272 (117 class, 78 struct, 77 enum) |
| Numbers | `TN` (274 names) | 2,456 | 53 (30 class, 14 struct, 9 enum) |
| Keynote | `KN` (1,265 names) | 3,976 (288 Swift classes) | 99 protocols from `$s` mangling |

Shared legacy iWork code appears under `OAD`, `OAI`, `SDWP`, `ED`, `TC`,
`GQD*`, `GSSP*` prefixes in every app.

## Per-application findings

### Pages

- Bundle: 174 template folders, 294 `.template` ZIP packages;
  `PagesNotificationServiceExtension.appex`;
  `EndNoteShim.xpc` (`com.apple.iWork.Pages.EndNoteShim`, URL scheme
  `com.apple.iwork.pages.endNotePlugin-v3`), plus the shared external
  resource accessor.
- `TP*` class groups: 159 UI/window/inspector/TOC/canvas
  (`TPAdaptiveDocumentWindowController`, `TPCanvasEditor`,
  `TPHUDController`, `TPMacPageNavigatorViewController`), 201 document
  model (`TPDocumentRoot`, `TPBodyInfo`, `TPFootnoteContainerInfo`,
  `TPDrawablesZOrder`, `TPArchivedUIState`), 27 import/export
  (`TPMacExportEPUBOptionsViewController`, `TPMacExportPDFOptionsViewController`,
  `TPMacExportWordOptionsViewController`, `TPMacCompatibilityDelegate`),
  7 mail merge (`TPMailMergeNumbersDocument`, `TPMailMergeTNFormBasedSheetShim`),
  0 `TP`-prefixed password classes.
- Embedded schemas: `TPArchives.proto`, 32 messages
  (`DocumentArchive, ThemeArchive, SettingsArchive, SectionArchive,
  PageTemplateArchive, SectionTemplateArchive, PageHintArchive,
  TopicNumberHintsArchive, UIStateArchive, ViewStateRootArchive,
  MailMergeSettingsArchive, ...`); `TPCommandArchives.proto`, 29 messages
  (undo/redo command payloads for sections, drawables, footnotes, change
  tracking, page templates, selection transformers).
- Document UTIs: owns `com.apple.iwork.pages.pages`, `.pages-tef`,
  `.sffpages`, `.template`, `.sfftemplate`; imports Word
  (`com.microsoft.word.doc/.dot`, `org.openxmlformats.wordprocessingml.document`
  and macro-enabled variants), RTF/RTFD, plain text, Notes archives and
  iBooks Author book types. URL scheme: `com.apple.iwork.pages-share`.
- Export paths in strings: PDF, Word, EPUB, RTF, text, Pages.
- Only Pages links `AddressBook.framework` (consistent with mail merge).

### Numbers

- Bundle: 17 `TS*` frameworks, none Numbers-specific;
  `NumbersNotificationServiceExtension.appex`; shared XPC broker with nested
  `com.apple.iWork.TCMovieExtractor.xpc` and
  `com.apple.iWork.ExternalResourceValidator.xpc`; 40 `.nmbtemplate`
  template packages.
- `TN*` class groups: 109 `TNMac*` UI, 31 sheets/tables, 30 inspectors,
  22 chart, 28 command, 12 import/export, 0 `TN`-prefixed password classes.
- Embedded schemas: `TNArchives.proto` (21 messages). `DocumentArchive`
  holds an ordered sheet list plus calculation engine, stylesheet, theme,
  sidebar order, UI state and print geometry; `SheetArchive` carries page and
  print settings, headers/footers, guides and layout direction;
  `FormBasedSheetArchive` is one table-backed sheet. `TNCommandArchives.proto`
  has 41 messages. `TSCEArchives.proto` is not embedded in the app binary but
  in `TSTables.framework` (101 messages, package `TSCE`, e.g.
  `CellRecordArchive`, `CellDependenciesArchive`, `RTreeNodeArchive`).
- Document UTIs: owns `com.apple.iwork.numbers.*`; imports 12 Excel UTIs
  (`xls/xlt/xla/xlam`, OOXML workbook/template variants), CSV and TSV.
  URL scheme: `com.apple.iwork.numbers-share`.
- The shared `ExternalResourceAccessor.xpc` brokers document-referenced
  external resources (`TCExternalResourceAccessorSession`).

### Keynote

- Bundle: 18 frameworks (the only app with `KNAnimation.framework`,
  `com.apple.iWork.KNAnimation`), 61 themes and 122 `.kth` template packages,
  558 resource entries including animation parameter groups.
- `KN*` class groups: 373 UI/window/inspector, 248 builds/animations,
  185 playback, 96 slides, 81 presenter notes, 39 transitions, 21 export,
  6 password/security (`KNMacPasswordInspectorPaneController`,
  `KNMacPlaybackExitPasswordPanel`). 495 classes are `KNMac*`.
- Embedded schemas: `KNArchives.proto` (55 messages) and
  `KNCommandArchives.proto` (67), plus SOS variants.
  `ShowArchive` owns `uiState`, `theme`, `slideTree`, size, stylesheet,
  recording, soundtrack and presentation mode; `SlideTreeArchive` is
  `{rootSlideNode, slides}`; `SlideNodeArchive` is a tree node with cached
  `hasBuilds/hasTransition/hasNote` flags; `SlideArchive` owns placeholders,
  builds, build chunks, transition, notes and drawable order;
  `BuildArchive`/`BuildChunkArchive` describe object builds;
  `AnimationAttributesArchive`/`TransitionAttributesArchive` describe
  effects; `RecordingArchive` and friends record the presentation.
- Document UTIs: owns `com.apple.iwork.keynote.key/.kth/.kpf/.kpdc`; imports
  PowerPoint (`ppt/pptx/pps/ppsx/pot/potx` and macro-enabled). URL scheme:
  `com.apple.iwork.keynote-share`.
- Keynote alone links the media stack: `AVFAudio`, `AudioToolbox`,
  `VideoToolbox`, `CoreMediaIO`, `CoreVideo`, `MetalPerformanceShaders`,
  `IOSurface`, `CryptoKit`, `Security`, `StoreKit`, `ContactsUI`.
  Movie exporters include `KNMovieExportWriter` and
  `KNAnimatedGIFExportWriter`; codecs referenced include H.264, HEVC,
  Apple ProRes 422 variants and animated GIF.

## Shared UI layer (`TSApplication.framework`)

Ghidra recovered 84,408 functions. The Mac UI layer is dominated by
`TMA*` classes (1,253 in the framework) over `TSA*` (391), `TSD*` (220),
`TSC*` (122), `TSW*` (102), `TSK*` (91). Direct-superclass statistics from
the class metadata: `NSView` 184, `TMAInspectorPaneController` 180,
`TMAInspectorPaneControllerAccessibility` 154,
`TSAccessibilitySafeCategory` 136, `NSViewController` 94,
`TMAChartInspectorPaneGroupController` 72.

Decompiled examples:

- `TMAInspectorPaneController` exposes 104 functions
  (`paneWithNibName:`, `setRepresentedObject:`, `viewWillLayout`, ...), i.e.
  the inspector is the app's central UI composition unit.
- `TMAApplicationDelegate::applicationDidFinishLaunching:` (116 functions on
  the delegate) sets up the app-level controllers.
- 469 password-related functions were recovered, for example
  `TSAImportController::isPasswordProtected` and
  `TSACollaborationBackgroundSyncPasswordManager` keychain handling.

## Document format (IWA) reverse engineered

### Package layout

An iWork document/template is a ZIP package (stored entries):

```
Index/*.iwa                     archived object graph, split per component
Index/Tables/*.iwa              Numbers only
Metadata/Properties.plist       revision, documentUUID, versionUUID,
                                privateUUID, stableDocumentUUID,
                                fileFormatVersion, shareUUID
Metadata/DocumentIdentifier     document UUID as ASCII
Data/*                          referenced media (jpeg/png/pdf/...)
```

### IWA stream

Verified from bytes and confirmed in decompiled code:

1. A `.iwa` file is a sequence of blocks:
   `[1-byte version = 0][3-byte little-endian compressed length][Snappy block]`.
   `TSPSnappyComponentWriteChannel::writeBlock` builds exactly this header
   (`*buf = 0; *(short *)(buf+1) = len; buf[3] = len >> 16`) over a
   `snappy::ByteArraySource` -> `snappy::UncheckedByteArraySink` compression,
   with a `0x10000` (64 KiB) buffer at `this + 0x10010`.
2. The concatenated uncompressed blocks form one record stream:
   `[varint ArchiveInfo length][ArchiveInfo protobuf][sum of MessageInfo.length bytes of message data]`, repeated.
   `TSPComponentParser::readFromStream:error:` is a state machine:
   state 0 `readArchiveInfoLengthFromStream:error:` reads the varint through
   `google::protobuf::io::CodedInputStream`; state 1
   `readArchiveInfoFromStream:error:` requires the declared length to be
   available, parses `TSP::ArchiveInfo` via
   `MessageLite::ParseFromCodedStream`, and sums `MessageInfo.length`
   (`TSPComponentParserArchiveLengthForArchiveInfo` iterates the MessageInfo
   array and adds each entry's `+0xcc` length); state 2
   `readArchiveFromStream:error:` requires that many data bytes, hands them
   to the delegate (`componentParser:didReadArchiveInfo:stream:error:`) and
   returns to state 0.
3. `ArchiveInfo.identifier` matches the component number in the file name
   (e.g. `AnnotationAuthorStorage-1166962.iwa`).

A decoder implementing exactly this layout (`iwa_layout.py`, raw Snappy block
decoder + varint walker) consumes every sampled `.iwa` file to the last byte
with no trailing data. Sampled and verified:

- Pages template: 6 files (Document, DocumentMetadata, DocumentStylesheet,
  Metadata, CalculationEngine, AnnotationAuthorStorage).
- Numbers template: 36 files including all 30 `Index/Tables/*.iwa`.
- Keynote template: 24 files.
- A second Pages template used during the format work.

Block payloads are capped at 64 KiB uncompressed; records may straddle
blocks (the 5-block `DocumentStylesheet.iwa` is one continuous record
stream).

### Protobuf schemas recovered

The binaries embed their compiled `FileDescriptorProto` data. It was
recovered with `descriptor_pb2.FileDescriptorProto` by locating
`0x0a <len> "<name>.proto"` in the binary and parsing to the end of the last
valid wire-format field. Recovered schemas:

- `TSPArchiveMessages.proto` (package `TSP`, in `TSPersistence`):
  - `ArchiveInfo {1 optional uint64 identifier; 2 repeated MessageInfo message_infos; 3 optional bool should_merge}`
  - `MessageInfo {1 required uint32 type; 2 repeated uint32 version; 3 required uint32 length; 4 repeated FieldInfo field_infos; 5 repeated uint64 object_references; 6 repeated uint64 data_references; 7 optional uint32 base_message_index; 8 repeated uint32 diff_merge_version; 9 optional FieldPath diff_field_path; 10 repeated FieldPath fields_to_remove; 11 repeated uint32 diff_read_version}`
  - `PackageMetadata {1 last_object_identifier; 2 revision; 3 components; 4 datas; 5 read_version; 6 write_version; 7 file_format_version; 8 save_token; 9 preferred_package_type; 10 data_metadata_map; 11 versioned_components}`
  - `ComponentInfo`, `DataInfo` (identifier, digest, file names, download/upload state, encryption_info, ...), `EncryptionInfo`/`EncryptionBlockInfo`, `ObjectUUIDMapEntry`, `FieldInfo`, `FieldPath`.
- `TSPMessages.proto`: `Reference`, `DataReference`, `SparseReferenceArray`, `UUID`, `Color`, `Path`, `IndexSet`, ...
- `TSPDatabaseMessages.proto`: database data archives.
- Per-app: `TPArchives.proto` / `TNArchives.proto` / `KNArchives.proto` plus
  their command archives and SOS variants.

Cross-check against real data: decoding a bundled template's `Metadata.iwa`
with the recovered `PackageMetadata` field map yields
`last_object_identifier = 1166979`, revision identifier
`7755E1C9-90E3-4D0B-BF3B-B94D9F60AF39` (matches
`Metadata/Properties.plist`), 5 component entries, 7 data entries,
`read_version = [10,0,0]`, `write_version = [10,0,0]`,
`file_format_version = [13,2,0]` (matches `fileFormatVersion 13.2.0` in the
plist) and `save_token = 1086`.

## Encryption

`TSPersistence` imports CommonCrypto `CCCryptorCreate/Update/Final`,
`CCHmac*` and `CC_SHA1*`. The document layer has `TSPCryptoReadChannel`,
`TSPCryptoWriteChannel`, `TSPCryptoInfoInternal`, `TSPMutableCryptoInfoInternal`
and per-block encryption info (`EncryptionInfo.block_infos`), plus a password
verifier (`checkKey:againstPassphraseVerifier:`). The legacy Office import/export
path uses `OCCDecryptor/OCCEncryptor`, `OCCSHA256Hash`, `OCCHmac` and
`OCCEncryptionInfoReader`; selectors include
`initAes128KeyFromPassphrase:length:iterationCount:saltData:`.
Pages/Numbers/Keynote have no app-prefixed password classes; the machinery is
shared.

## Coverage and limits

- Only arm64 slices were analyzed; x86_64 behavior is unverified.
- Static analysis only: no runtime observation, and no claim that a path is
  reached at runtime follows from these findings.
- Deep Ghidra work covered the Pages main binary, `TSPersistence` and
  `TSApplication`. Numbers and Keynote were covered statically (see above);
  their shared frameworks are the same builds as Pages'.
- Class/subsystem grouping is a name-prefix heuristic, not semantic proof.
- Template verification: one package per app was fully byte-verified (plus a
  second Pages package); `.iwa` counts vary per package (Numbers: 36-517).
- Template metadata shows older file format versions (e.g. 13.2.0 in the
  Pages/Keynote samples, 11.2.6 in a Numbers sample) than the installed app
  14.5, so template-embedded documents are not necessarily written by this
  app version.
