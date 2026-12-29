import CurrentsClient
import CurrentsTransport
import SwiftUI

/// The Mac app: one window that shows the owner's status, a new dataset's
/// setup or else the accounts, their positions, evidence and
/// reconciliation, the review inbox, the register, reports, the imported
/// rows, the forecasts, the plan, the holdings and backups, and a sheet for
/// each change it makes, renaming and closing the selected account and
/// recording its manual values included. It reaches the owner only through `XPCClient`
/// as the `app` kind, and it restores no window content at launch.
@main
struct CurrentsApp: App {
    @State private var model: OwnerStatusModel
    @State private var directory: DirectoryModel
    @State private var commands: CommandFlow
    @State private var review: ReviewModel
    @State private var register: HistoryModel
    @State private var reports: ReportModel
    @State private var positions: PositionModel
    @State private var explanation: ExplanationModel
    @State private var setup: DatasetSetupModel
    @State private var addingCurrency = false
    @State private var accounts: AccountSetupModel
    @State private var addingAccount = false
    /// The account the Rename sheet renames, and the name it shows.
    @State private var renaming: UUID?
    @State private var newName = ""
    @State private var organization: OrganizationModel
    @State private var organizing = false
    @State private var rules: RulesModel
    @State private var ruling = false
    @State private var imports: ImportModel
    @State private var importing = false
    @State private var importedRows: ImportedRowsModel
    @State private var forecasts: ForecastModel
    @State private var planning: PlanningModel
    @State private var manualValues: ManualValuesModel
    @State private var valuing = false
    @State private var reconciliation: ReconciliationModel
    @State private var investments: InvestmentModel
    @State private var backups: BackupStatusModel
    /// Whether the detail shows the selected account's reconciliation.
    @State private var reconciling = false
    @State private var selection: Sidebar?
    /// The row whose evidence the detail shows, and the basis it read at.
    @State private var opened: (row: PositionRow, basis: ReadBasis)?
    /// The fixture's effective end in Debug fixture mode, or nil.
    private let fixtureEnd: CivilDate?
    /// Where each report's effective scope ends: today, or a fixture's date.
    private let reportEnd: CivilDate

    init() {
        let link = Self.link()
        _model = State(initialValue: OwnerStatusModel(
            registration: OwnerRegistration(service: SystemAgentService()), link: link
        ))
        var fixtureEnd: CivilDate?
        var read = ReadClient(link: link)
        var newID: () -> UUID = UUID.init
        var newRecordID: () -> UUID = UUID.init
        #if DEBUG
        // A fixture answers only the requests it recorded, so the app sends
        // them at the fixture's instant and date and with its command and
        // record IDs.
        if let fixture = link as? FixtureLink {
            if let instant = fixture.instant {
                read = ReadClient(link: link, clock: { instant })
            }
            fixtureEnd = fixture.end
            var recorded = fixture.commands.makeIterator()
            newID = { recorded.next() ?? UUID() }
            var records = fixture.records.makeIterator()
            newRecordID = { records.next() ?? UUID() }
        }
        #endif
        self.fixtureEnd = fixtureEnd
        let directory = DirectoryModel(read: read)
        let commands = CommandFlow(read: read, link: link, launcher: Self.launcher(for: link), newID: newID)
        _directory = State(initialValue: directory)
        _commands = State(initialValue: commands)
        _review = State(initialValue: ReviewModel(read: read, directory: directory, flow: commands, settings: .standard))
        let today = fixtureEnd ?? Self.calendarToday
        _register = State(initialValue: HistoryModel(read: read, directory: directory, today: today))
        let reports = ReportModel(read: read, directory: directory)
        (reports.start, reports.end) = (CivilDate(year: today.year, month: today.month, day: 1), today)
        _reports = State(initialValue: reports)
        reportEnd = today
        _positions = State(initialValue: PositionModel(read: read, directory: directory))
        _explanation = State(initialValue: ExplanationModel(read: read))
        _setup = State(initialValue: DatasetSetupModel(
            directory: directory, flow: commands, timezone: TimeZone.current.identifier,
            currency: Locale.current.currency?.identifier, newID: newRecordID
        ))
        _accounts = State(initialValue: AccountSetupModel(read: read, directory: directory, flow: commands, newID: newRecordID))
        _organization = State(initialValue: OrganizationModel(directory: directory, flow: commands))
        _rules = State(initialValue: RulesModel(read: read, directory: directory, flow: commands, newID: newRecordID))
        _imports = State(initialValue: ImportModel(read: read, directory: directory, flow: commands, newID: newRecordID))
        _importedRows = State(initialValue: ImportedRowsModel(
            read: read, directory: directory, flow: commands, newID: newRecordID
        ))
        _forecasts = State(initialValue: ForecastModel(read: read, directory: directory, flow: commands))
        _planning = State(initialValue: PlanningModel(read: read, directory: directory, flow: commands, newID: newRecordID))
        _manualValues = State(initialValue: ManualValuesModel(
            read: read, directory: directory, flow: commands, newID: newRecordID
        ))
        _reconciliation = State(initialValue: ReconciliationModel(read: read, directory: directory, flow: commands))
        _investments = State(initialValue: InvestmentModel(read: read, directory: directory))
        _backups = State(initialValue: BackupStatusModel(link: link, launcher: BundledHelper()))
    }

    /// The bundled authorization helper. Over a `FixtureLink`, which has no
    /// owner for the helper to reach, a launcher that approves every preview
    /// without running the helper.
    private static func launcher(for link: any OwnerLink) -> any ApprovalLauncher {
        #if DEBUG
        if link is FixtureLink { return FixtureApproval() }
        #endif
        return BundledHelper()
    }

    /// The owner's `XPCClient`. A Debug build launched with
    /// `-CurrentsFixture <path>` reads a `FixtureLink` over that file
    /// instead, so the owner can check each view by hand.
    private static func link() -> any OwnerLink {
        #if DEBUG
        let arguments = ProcessInfo.processInfo.arguments
        if let flag = arguments.firstIndex(of: "-CurrentsFixture"), flag + 1 < arguments.count,
           let fixture = try? FixtureLink(contentsOf: URL(fileURLWithPath: arguments[flag + 1])) {
            return fixture
        }
        #endif
        return XPCClient(client: .app, trust: CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:]))
    }

    var body: some Scene {
        Window("Currents", id: "main") {
            NavigationSplitView { sidebar } detail: { detail }
            .onChange(of: selection) { (opened, reconciling) = (nil, false) }
            .onChange(of: commands.state) {
                Task {
                    // The organization model reads the flow's state first,
                    // before any reload awaits, so a Close in the meantime
                    // cannot drop its commit's inverse.
                    if await organization.afterCommand() {
                        await register.load()
                        organization.reselect(from: register)
                    }
                    if await rules.afterCommand() { await register.load() }
                    await setup.afterCommand()
                    if await accounts.afterCommand() { await positions.load(effectiveEnd: today) }
                    await imports.afterCommand()
                    if await importedRows.afterCommand() { await positions.load(effectiveEnd: today) }
                    await review.afterCommand()
                    await forecasts.afterCommand()
                    await planning.afterCommand()
                    if await manualValues.afterCommand() { await positions.load(effectiveEnd: today) }
                    await reconciliation.afterCommand()
                }
            }
            .task {
                await model.refresh()
                await directory.load()
                await positions.load(effectiveEnd: today)
                await accounts.loadCatalog(effectiveEnd: today)
            }
            // The Adopt as Loan Payment sheet, the planning editor, the New
            // Account sheet, the Organize sheet and the Rules sheet show their
            // own refusals.
            .sheet(isPresented: Binding {
                commands.state != .idle && importedRows.loanPayment == nil && planning.editor == nil
                    && !addingAccount && !organizing && !ruling
            } set: {
                if !$0 { _ = commands.close() }
            }) {
                ApprovalSheet(flow: commands, directory: directory.reading.value) { legName($0) }
            }
            .sheet(isPresented: $organizing) {
                OrganizeView(model: organization, flow: commands, directory: directory.reading.value) { legName($0) } close: {
                    organizing = false
                }
            }
            .sheet(isPresented: $ruling) {
                RulesView(model: rules, flow: commands, directory: directory.reading.value) { legName($0) } perform: { action in
                    Task {
                        await read(after: action)
                        await rules.load(effectiveEnd: today)
                    }
                } close: {
                    ruling = false
                }
            }
        }
        .restorationBehavior(.disabled)
        .commands {
            CommandMenu("Owner") {
                ForEach(OwnerAction.allCases, id: \.self) { action in
                    Button(action.title) { Task { await model.perform(action) } }
                        .disabled(model.status.action != action)
                }
            }
            CommandMenu("Review") {
                ForEach(Array(Self.marks.enumerated()), id: \.element) { index, disposition in
                    Button("Mark \(disposition.rawValue)") { Task { await review.mark(disposition, reason: review.reason) } }
                        .keyboardShortcut(KeyEquivalent(Character("\(index + 1)")))
                        .disabled(selection != .review || review.selection.isEmpty || commands.state != .idle)
                }
            }
            CommandMenu("Dataset") {
                Button("Add Currency…") { addingCurrency = true }
                    .disabled(directory.reading.value == nil || setup.needed || commands.state != .idle)
                Button("New Account…") { addingAccount = true }
                    .disabled(directory.reading.value == nil || setup.needed || commands.state != .idle)
                Button("Rename Account…") {
                    (renaming, newName) = (selectedAccount, revisable?.displayName ?? "")
                }
                .disabled(revisable == nil || commands.state != .idle)
                Button("Close Account") {
                    if let account = selectedAccount { Task { await accounts.close(account) } }
                }
                .disabled(revisable?.lifecycle != "Open" || commands.state != .idle)
                Button("Values…") {
                    guard let component = revisable?.component else { return }
                    valuing = true
                    Task { await manualValues.load(component: component, effectiveEnd: today) }
                }
                .disabled(revisable?.external != true || revisable?.lifecycle != "Open" || commands.state != .idle)
                Button("Reconcile Account…") {
                    guard let account = selectedAccount else { return }
                    (opened, reconciling) = (nil, true)
                    Task { await reconciliation.open(account: account, effectiveEnd: today) }
                }
                .disabled(selectedAccount == nil || commands.state != .idle)
                Button("Rules…") { openRules(from: nil) }
                    .disabled(directory.reading.value == nil || setup.needed || commands.state != .idle)
                Button("Import File…") {
                    importing = true
                    Task { await imports.loadFormats(effectiveEnd: today) }
                }
                .disabled(directory.reading.value == nil || setup.needed || commands.state != .idle)
            }
            CommandGroup(after: .undoRedo) {
                if selection == .importedRows {
                    Button("Undo Adoption") { Task { await importedRows.undo() } }
                        .disabled(!importedRows.canUndo || commands.state != .idle)
                }
                Button("Undo Organization Change") { Task { await organization.undo() } }
                    .keyboardShortcut("z", modifiers: [.command, .option])
                    .disabled(!organization.canUndo || commands.state != .idle)
            }
            CommandGroup(before: .toolbar) {
                Button("Refresh") { Task { await read(after: .refresh) } }
                    .keyboardShortcut("r")
            }
        }
    }

    /// The accounts once the dataset is set up, the review inbox, the
    /// register, reports, the imported rows, the forecasts, the plan and the
    /// holdings.
    private var sidebar: some View {
        List(selection: $selection) {
            if !setup.needed {
                Section("Accounts") {
                    ForEach(directory.reading.value?.accounts ?? []) { account in
                        Text(account.displayName)
                            .accessibilityLabel(account.displayName)
                            .tag(Sidebar.account(account.id))
                    }
                }
            }
            Section("Review") {
                Text("Inbox").tag(Sidebar.review)
            }
            Section("Register") {
                Text("Register").tag(Sidebar.register)
            }
            Section("Reports") {
                Text("Reports").tag(Sidebar.reports)
            }
            Section("Imported Rows") {
                Text("Imported Rows").tag(Sidebar.importedRows)
            }
            Section("Forecasts") {
                Text("Forecasts").tag(Sidebar.forecasts)
                Text("Plan").tag(Sidebar.planning)
            }
            Section("Investments") {
                Text("Holdings").tag(Sidebar.holdings)
            }
            Section("Backups") {
                Text("Backups").tag(Sidebar.backups)
            }
        }
        .sheet(isPresented: $addingCurrency) {
            AddCurrencyView(model: setup) { addingCurrency = false }
        }
        .sheet(isPresented: $addingAccount) {
            AccountSetupView(model: accounts) { addingAccount = false }
        }
        .sheet(isPresented: Binding { renaming != nil } set: { if !$0 { renaming = nil } }) {
            RenameAccountView(name: $newName) {
                if let account = renaming {
                    let name = newName
                    Task { await accounts.rename(account, to: name) }
                }
            } close: { renaming = nil }
        }
        .sheet(isPresented: $importing) {
            ImportView(model: imports) { importing = false }
        }
        .sheet(isPresented: $valuing) {
            ManualValuesView(model: manualValues) { valuing = false }
        }
    }

    /// The review inbox, the register, reports, the imported rows, the
    /// forecasts, the plan, the holdings or backups when the sidebar selects
    /// them, and otherwise the owner's status, the directory's reading and the
    /// dataset's setup or else the positions.
    @ViewBuilder private var detail: some View {
        if selection == .review {
            ReviewView(model: review, units: directory.reading.value?.units ?? [], today: today)
        } else if selection == .register {
            RegisterView(model: register) { action in
                Task {
                    await read(after: action)
                    await register.load()
                }
            } organize: { legs in
                organization.legs = register.legs(legs)
                organizing = true
            } makeRule: { leg in
                openRules(from: leg)
            }
        } else if selection == .reports {
            ReportsView(model: reports, accounts: directory.reading.value?.accounts ?? [], today: reportEnd) { action in
                Task {
                    await read(after: action)
                    await reports.load(effectiveEnd: reportEnd)
                }
            }
        } else if selection == .importedRows {
            let accounts = directory.reading.value?.accounts ?? []
            ImportedRowsView(model: importedRows, accounts: accounts, idle: commands.state == .idle, today: today) { action in
                Task {
                    await read(after: action)
                    await importedRows.load(effectiveEnd: today)
                }
            }
        } else if selection == .forecasts {
            ForecastView(model: forecasts, idle: commands.state == .idle, today: today) { action in
                Task {
                    await read(after: action)
                    await forecasts.load(effectiveEnd: today)
                }
            }
        } else if selection == .planning {
            PlanningView(model: planning, directory: directory.reading.value, idle: commands.state == .idle, today: today) { action in
                Task {
                    await read(after: action)
                    await planning.load(effectiveEnd: today)
                }
            }
        } else if selection == .holdings {
            InvestmentView(model: investments, accounts: directory.reading.value?.accounts ?? [], today: today) { action in
                Task {
                    await read(after: action)
                    await investments.load(effectiveEnd: today)
                }
            }
        } else if selection == .backups {
            BackupStatusView(model: backups)
        } else {
            VStack(spacing: 16) {
                OwnerStatusView(model: model)
                ReadingStateView(reading: directory.reading) { action in Task { await read(after: action) } }
                if setup.needed {
                    DatasetSetupView(model: setup, idle: commands.state == .idle)
                } else {
                    if let changed = accounts.changed { Text(changed) }
                    positionsOrEvidence
                }
            }
        }
    }

    /// The selected account's reconciliation, the opened row's evidence, or
    /// else the selected account's positions.
    @ViewBuilder private var positionsOrEvidence: some View {
        if reconciling {
            ReconciliationView(model: reconciliation, today: today, idle: commands.state == .idle) { action in
                Task {
                    await read(after: action)
                    await reconciliation.load()
                    if let end = reconciliation.periodEnd { await reconciliation.loadStatements(through: end) }
                }
            } done: {
                reconciling = false
            }
        } else if let opened, let component = opened.row.component {
            EvidenceView(model: explanation, row: opened.row) { self.opened = nil } perform: { action in
                Task {
                    guard action == .retry else { return await read(after: action) }
                    await model.retry()
                    await explanation.load(component: component, at: opened.basis)
                }
            }
        } else {
            let account = directory.reading.value?.accounts.first { Sidebar.account($0.id) == selection }
            PositionView(model: positions, account: account) { row in open(row) } perform: { action in
                Task { await read(after: action) }
            }
        }
    }

    /// The account the sidebar selects, or nil.
    private var selectedAccount: UUID? {
        if case .account(let id) = selection { id } else { nil }
    }

    /// The selected account's catalog entry, which Rename and Close revise,
    /// or nil.
    private var revisable: CatalogEntryV1? { selectedAccount.flatMap { accounts.entry($0) } }

    /// Where the positions' and the inbox's effective scope ends: the
    /// fixture's date, or else today in the owner's calendar at each read.
    private var today: CivilDate { fixtureEnd ?? Self.calendarToday }

    /// Today in the owner's calendar.
    private static var calendarToday: CivilDate {
        let day = Calendar.current.dateComponents([.year, .month, .day], from: Date())
        return CivilDate(year: day.year ?? 1970, month: day.month ?? 1, day: day.day ?? 1)
    }

    /// The Review menu's marks, on Command-1 to Command-4.
    private static let marks: [ReviewDisposition] = [.reviewed, .flagged, .resolved, .unreviewed]

    /// Unlocks or reconnects as `action` asks, closes any evidence, then
    /// reads the directory and the positions again.
    private func read(after action: ReadingAction) async {
        switch action {
        case .unlock: await model.unlock()
        case .retry: await model.retry()
        case .refresh: break
        }
        opened = nil
        await directory.load()
        await positions.load(effectiveEnd: today)
        await accounts.loadCatalog(effectiveEnd: today)
    }

    /// Opens the Rules sheet, with a new rule from `leg` when one is given,
    /// and reads the rules and grants.
    private func openRules(from leg: UUID?) {
        rules.leg = leg.flatMap { register.legs([$0]).first }
        ruling = true
        Task { await rules.load(effectiveEnd: today) }
    }

    /// A leg's register row, or its ID when the register does not list it.
    private func legName(_ leg: UUID) -> String {
        let shown = register.reading.value
        return ((shown?.dated ?? []) + (shown?.unknownDate ?? [])).first { $0.id == leg }?.text ?? leg.uuidString.lowercased()
    }

    /// Shows `row`'s evidence, read at the basis of the positions it is in.
    private func open(_ row: PositionRow) {
        guard let component = row.component, let basis = positions.reading.basis else { return }
        opened = (row, basis)
        Task { await explanation.load(component: component, at: basis) }
    }
}

/// What the sidebar selects: an account, the review inbox, the register,
/// reports, the imported rows, the forecasts, the plan, the holdings or
/// backups.
private enum Sidebar: Hashable {
    case account(UUID)
    case review, register, reports, importedRows, forecasts, planning, holdings, backups
}

#if DEBUG
/// Approves every preview without running the helper.
private struct FixtureApproval: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}
#endif
