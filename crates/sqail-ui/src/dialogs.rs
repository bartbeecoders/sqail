//! Modal dialogs: service setup (first run), connection editor, confirmations.

use egui::{Color32, Id, Modal, RichText};
use sqail_client::proto::{
    AzureDatabase, AzureDiscovery, AzureServerKind, Connection, ConnectionInput, ConnectionParams,
    MssqlAuth, MssqlEncrypt, MssqlParams, PgSslMode, PostgresParams, SqliteParams, TestResult,
};
use uuid::Uuid;

use crate::app::{Msg, SqailApp};
use crate::local_service;
use crate::settings::ServiceProfile;
use crate::theme;

#[derive(Default)]
pub enum Dialog {
    #[default]
    None,
    Welcome(WelcomeForm),
    Connection(Box<ConnForm>),
    AzureDiscover(Box<DiscoverForm>),
    Settings(Box<crate::settings_ui::SettingsPage>),
    ConfirmDelete(Uuid, String),
    /// Closing the dirty tab with this id (ids, not indices: tabs before it
    /// may close while the dialog is open).
    ConfirmClose(u64),
    SaveSnippet {
        name: String,
        sql: String,
    },
    Import(Box<ImportForm>),
    ApplyEdits(Box<ApplyEdits>),
    DropTable(Box<DropTable>),
    /// Closing a tab (`Some(tab id)`) or quitting (`None`) with open transactions.
    ConfirmCloseTransaction(Option<u64>),
    /// Changing the connection of the tab with this id, which has an open
    /// transaction.
    ConfirmSwitchTransaction(u64, Option<Uuid>),
    /// Statements to confirm before they run.
    ConfirmRun(Box<ConfirmRun>),
    /// History → Clear.
    ConfirmClearHistory,
}

// ---------------------------------------------------------------- welcome --

#[derive(Default)]
pub struct WelcomeForm {
    pub url: String,
    pub token: String,
    pub busy: bool,
    pub error: Option<String>,
    /// Fingerprint seen on the server, awaiting the user's trust decision.
    pub fingerprint: Option<String>,
}

impl WelcomeForm {
    pub fn for_url(url: &str) -> Self {
        Self {
            url: url.into(),
            ..Default::default()
        }
    }

    pub fn on_probed(&mut self, r: Result<(String, sqail_client::proto::Health), String>) {
        self.busy = false;
        match r {
            Ok((fp, _)) => self.fingerprint = Some(fp),
            Err(e) => self.error = Some(e),
        }
    }
}

fn welcome(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::Welcome(form) = &mut app.dialog else {
        return;
    };
    let mut close = false;
    let mut provision = false;
    let mut probe = false;
    let mut adopt: Option<(ServiceProfile, String)> = None;
    let has_service = app.service.client.is_some();
    let local_available = local_service::find_binary().is_some();

    let resp = Modal::new(Id::unique("welcome")).show(ctx, |ui| {
        ui.set_width(520.0);
        ui.heading("Connect sqail to a sqail-service");
        ui.label(
            RichText::new("sqail never talks to databases directly. A sqail-service holds the connections and speaks HTTPS.")
                .weak(),
        );
        ui.add_space(8.0);

        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.strong("This computer");
            ui.label("Start (if needed) the sqail-service installed next to sqail and create a token for you.");
            ui.add_enabled_ui(!form.busy && local_available, |ui| {
                if ui.button("Use the local service").clicked() {
                    provision = true;
                }
            });
            if !local_available {
                ui.label(RichText::new("sqail-service was not found next to sqail or on PATH.").weak().small());
            }
        });
        ui.add_space(6.0);

        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.strong("Another service");
            egui::Grid::new("remote").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                let l = ui.label("URL");
                ui.add(egui::TextEdit::singleline(&mut form.url).hint_text("https://db-gateway:7443").desired_width(340.0)).labelled_by(l.id);
                ui.end_row();
                let l = ui.label("Token");
                ui.add(egui::TextEdit::singleline(&mut form.token).password(true).hint_text("sq2_…").desired_width(340.0)).labelled_by(l.id);
                ui.end_row();
            });
            match form.fingerprint.clone() {
                None => {
                    let ready = !form.busy && form.url.starts_with("https://") && !form.token.trim().is_empty();
                    if ui.add_enabled(ready, egui::Button::new("Connect")).clicked() {
                        probe = true;
                    }
                }
                Some(fp) => {
                    ui.add_space(4.0);
                    ui.label("The service presented this certificate (SHA-256). Compare it with the output of `sqail-service fingerprint` on the server:");
                    ui.add(egui::Label::new(RichText::new(&fp).monospace().small()).wrap());
                    ui.horizontal(|ui| {
                        let profile = |fingerprint: Option<String>| ServiceProfile {
                            name: form.url.trim_start_matches("https://").to_string(),
                            url: form.url.trim_end_matches('/').to_string(),
                            fingerprint,
                            local: false,
                            client_cert: None,
                            client_key: None,
                        };
                        if ui.button("Trust and connect").clicked() {
                            adopt = Some((profile(Some(fp.clone())), form.token.trim().to_string()));
                        }
                        if ui
                            .button("Use system trust")
                            .on_hover_text("For certificates issued by a CA your OS trusts")
                            .clicked()
                        {
                            adopt = Some((profile(None), form.token.trim().to_string()));
                        }
                        if ui.button("Back").clicked() {
                            form.fingerprint = None;
                        }
                    });
                }
            }
        });

        if form.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Working…");
            });
        }
        if let Some(e) = &form.error {
            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e);
        }
        if has_service {
            ui.separator();
            if ui.button("Cancel").clicked() {
                close = true;
            }
        }
    });
    if resp.should_close() && has_service {
        close = true;
    }

    if provision {
        form.busy = true;
        form.error = None;
        app.worker.run(async {
            Msg::Provisioned(
                local_service::provision()
                    .await
                    .map_err(|e| format!("{e:#}")),
            )
        });
    }
    if probe {
        form.busy = true;
        form.error = None;
        let url = form.url.trim().trim_end_matches('/').to_string();
        app.worker.run(async move {
            Msg::Probed(sqail_client::probe(&url).await.map_err(|e| e.to_string()))
        });
    }
    if let Some((profile, token)) = adopt {
        app.adopt_service(profile, &token);
    } else if close {
        app.dialog = Dialog::None;
    }
}

// ------------------------------------------------------------- connection --

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MsAuthChoice {
    Sql,
    Integrated,
    EntraInteractive,
    EntraPassword,
    EntraServicePrincipal,
    EntraManagedIdentity,
}

impl MsAuthChoice {
    const ALL: [Self; 6] = [
        Self::Sql,
        Self::Integrated,
        Self::EntraInteractive,
        Self::EntraPassword,
        Self::EntraServicePrincipal,
        Self::EntraManagedIdentity,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Sql => "SQL login",
            Self::Integrated => "Windows (integrated)",
            Self::EntraInteractive => "Microsoft Entra MFA (browser)",
            Self::EntraPassword => "Microsoft Entra password",
            Self::EntraServicePrincipal => "Microsoft Entra service principal",
            Self::EntraManagedIdentity => "Microsoft Entra managed identity",
        }
    }

    fn uses_user(self) -> bool {
        matches!(self, Self::Sql | Self::EntraPassword)
    }

    fn uses_password(self) -> bool {
        matches!(
            self,
            Self::Sql | Self::EntraPassword | Self::EntraServicePrincipal
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EngineChoice {
    Postgres,
    Mssql,
    Sqlite,
}

/// Which PostgreSQL certificate the file dialog is choosing.
#[derive(Clone, Copy)]
pub enum PgCertKind {
    Root,
    Client,
    Key,
}

/// Databases offered next to the Database field.
enum DbList {
    Loading,
    Ready(Vec<String>),
    Failed(String),
}

/// A Microsoft Entra browser sign-in the form can use.
struct EntraSession {
    account: Option<String>,
    /// The app the token was issued to; it is useless to another one.
    client_id: String,
    /// `None`: stored with the saved profile.
    refresh_token: Option<String>,
}

/// A sign-in going on in the browser.
struct EntraPending {
    url: String,
    /// Dropping it (Cancel, or closing the form) stops the sign-in.
    _cancel: tokio::sync::oneshot::Sender<()>,
}

pub struct ConnForm {
    editing: Option<Uuid>,
    /// A duplicate of this saved profile: its password and client key are
    /// copied unless new ones are typed.
    copy_of: Option<Uuid>,
    name: String,
    engine: EngineChoice,
    host: String,
    port: String,
    database: String,
    user: String,
    password: String,
    has_password: bool,
    pg_ssl: PgSslMode,
    pg_root_cert: String,
    pg_root_name: String,
    pg_client_cert: String,
    pg_client_cert_name: String,
    pg_client_key: String,
    pg_client_key_name: String,
    has_ssl_client_key: bool,
    /// The user cleared a stored client key and has not chosen a new one.
    pg_key_cleared: bool,
    /// A certificate file dialog to open on the next frame.
    pick: Option<PgCertKind>,
    ms_auth: MsAuthChoice,
    ms_tenant: String,
    ms_client_id: String,
    /// Entra password client-app override; API-only, kept when editing.
    ms_pw_client_id: Option<String>,
    ms_session: Option<EntraSession>,
    ms_pending: Option<EntraPending>,
    ms_instance: String,
    ms_encrypt: MssqlEncrypt,
    ms_trust: bool,
    sqlite_path: String,
    sqlite_create: bool,
    read_only: bool,
    pub confirm_writes: bool,
    color: Option<String>,
    environment: String,
    folder: String,
    test: Option<Result<TestResult, String>>,
    /// The ⏷ list next to Database: the settings it was fetched for, and the result.
    dbs: Option<(String, DbList)>,
    testing: bool,
    pub saving: bool,
    pub error: Option<String>,
    /// Tells this form's background results (test, certificate file) from
    /// those of a form that was closed meanwhile.
    pub nonce: u64,
    /// What the fields held when the form was first shown.
    baseline: Option<String>,
    /// Cancel or Esc on a changed form: asking whether to discard it.
    confirm_discard: bool,
}

impl ConnForm {
    pub fn new_default() -> Self {
        Self {
            editing: None,
            copy_of: None,
            name: String::new(),
            engine: EngineChoice::Postgres,
            host: "127.0.0.1".into(),
            port: "5432".into(),
            database: String::new(),
            user: String::new(),
            password: String::new(),
            has_password: false,
            pg_ssl: PgSslMode::Prefer,
            pg_root_cert: String::new(),
            pg_root_name: String::new(),
            pg_client_cert: String::new(),
            pg_client_cert_name: String::new(),
            pg_client_key: String::new(),
            pg_client_key_name: String::new(),
            has_ssl_client_key: false,
            pg_key_cleared: false,
            pick: None,
            ms_auth: MsAuthChoice::Sql,
            ms_tenant: String::new(),
            ms_client_id: String::new(),
            ms_pw_client_id: None,
            ms_session: None,
            ms_pending: None,
            ms_instance: String::new(),
            ms_encrypt: MssqlEncrypt::Required,
            ms_trust: false,
            sqlite_path: String::new(),
            sqlite_create: false,
            read_only: false,
            confirm_writes: false,
            color: None,
            environment: String::new(),
            folder: String::new(),
            test: None,
            dbs: None,
            testing: false,
            saving: false,
            error: None,
            nonce: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            baseline: None,
            confirm_discard: false,
        }
    }

    /// Everything the user can type or pick, to see whether the form changed.
    fn fields(&self) -> String {
        format!(
            "{:?}",
            [
                &self.name,
                &format!("{:?}", self.engine),
                &self.host,
                &self.port,
                &self.database,
                &self.user,
                &self.password,
                &format!("{:?}", self.pg_ssl),
                &self.pg_root_cert,
                &self.pg_client_cert,
                &self.pg_client_key,
                &format!("{}", self.pg_key_cleared),
                &format!("{:?}", self.ms_auth),
                &self.ms_tenant,
                &self.ms_client_id,
                self.ms_session
                    .as_ref()
                    .and_then(|s| s.refresh_token.as_ref())
                    .unwrap_or(&String::new()),
                &self.ms_instance,
                &format!("{:?} {}", self.ms_encrypt, self.ms_trust),
                &self.sqlite_path,
                &format!(
                    "{} {} {}",
                    self.sqlite_create, self.read_only, self.confirm_writes
                ),
                &format!("{:?}", self.color),
                &self.environment,
                &self.folder,
            ]
        )
    }

    pub fn edit(c: &Connection) -> Self {
        let mut f = Self::new_default();
        f.editing = Some(c.id);
        f.name = c.name.clone();
        f.has_password = c.has_password;
        f.read_only = c.read_only;
        f.confirm_writes = c.confirm_writes;
        f.color = c.color.clone();
        f.environment = c.environment.clone().unwrap_or_default();
        f.folder = c.folder.clone().unwrap_or_default();
        match &c.params {
            ConnectionParams::Postgres(p) => {
                f.engine = EngineChoice::Postgres;
                f.host = p.host.clone();
                f.port = p.port.to_string();
                f.database = p.database.clone();
                f.user = p.user.clone();
                f.pg_ssl = p.ssl_mode;
                f.pg_root_cert = p.ssl_root_cert.clone().unwrap_or_default();
                f.pg_client_cert = p.ssl_client_cert.clone().unwrap_or_default();
                f.has_ssl_client_key = c.has_ssl_client_key;
            }
            ConnectionParams::Mssql(p) => {
                f.engine = EngineChoice::Mssql;
                f.host = p.host.clone();
                f.port = p.port.to_string();
                f.database = p.database.clone().unwrap_or_default();
                f.ms_instance = p.instance.clone().unwrap_or_default();
                f.ms_encrypt = p.encrypt;
                f.ms_trust = p.trust_server_certificate;
                match &p.auth {
                    MssqlAuth::Sql { user } => f.user = user.clone(),
                    MssqlAuth::Integrated => f.ms_auth = MsAuthChoice::Integrated,
                    MssqlAuth::EntraInteractive {
                        user,
                        tenant,
                        client_id,
                    } => {
                        f.ms_auth = MsAuthChoice::EntraInteractive;
                        f.ms_tenant = tenant.clone().unwrap_or_default();
                        f.ms_client_id = client_id.clone().unwrap_or_default();
                        f.ms_session = c.has_password.then(|| EntraSession {
                            account: user.clone(),
                            client_id: f.ms_client_id.clone(),
                            refresh_token: None,
                        });
                        // The stored secret is no password for another method.
                        f.has_password = false;
                    }
                    MssqlAuth::EntraPassword {
                        user,
                        tenant,
                        client_id,
                    } => {
                        f.ms_auth = MsAuthChoice::EntraPassword;
                        f.user = user.clone();
                        f.ms_tenant = tenant.clone().unwrap_or_default();
                        f.ms_pw_client_id = client_id.clone();
                    }
                    MssqlAuth::EntraServicePrincipal { tenant, client_id } => {
                        f.ms_auth = MsAuthChoice::EntraServicePrincipal;
                        f.ms_tenant = tenant.clone();
                        f.ms_client_id = client_id.clone();
                    }
                    MssqlAuth::EntraManagedIdentity { client_id } => {
                        f.ms_auth = MsAuthChoice::EntraManagedIdentity;
                        f.ms_client_id = client_id.clone().unwrap_or_default();
                    }
                }
            }
            ConnectionParams::Sqlite(p) => {
                f.engine = EngineChoice::Sqlite;
                f.sqlite_path = p.path.clone();
                f.sqlite_create = p.create;
            }
            // Not offered for editing (the sidebar shows it as unsupported).
            ConnectionParams::Other(_) => {}
        }
        f
    }

    /// A new profile in `folder`.
    pub fn in_folder(folder: Option<String>) -> Self {
        Self {
            folder: folder.unwrap_or_default(),
            ..Self::new_default()
        }
    }

    /// A new profile prefilled from `c`, named “… (copy)”.
    pub fn duplicate(c: &Connection, taken: &[&str]) -> Self {
        let mut f = Self::edit(c);
        f.editing = None;
        f.copy_of = Some(c.id);
        f.name = copy_name(&c.name, taken);
        f
    }

    /// The saved profile whose stored secrets fill in what the form omits.
    fn secret_source(&self) -> Option<Uuid> {
        self.editing.or(self.copy_of)
    }

    fn interactive(&self) -> bool {
        self.engine == EngineChoice::Mssql && self.ms_auth == MsAuthChoice::EntraInteractive
    }

    /// The browser sign-in for the client ID in the form.
    fn session(&self) -> Option<&EntraSession> {
        self.ms_session
            .as_ref()
            .filter(|s| s.client_id.trim() == self.ms_client_id.trim())
    }

    /// Whether the saved profile holds a password or sign-in this form can use.
    fn has_stored_secret(&self) -> bool {
        if self.interactive() {
            self.session().is_some_and(|s| s.refresh_token.is_none())
        } else {
            self.has_password
        }
    }

    /// Start a browser sign-in; the caller opens its page and awaits it.
    fn start_sign_in(
        &mut self,
    ) -> Option<(
        sqail_client::entra::SignIn,
        tokio::sync::oneshot::Receiver<()>,
    )> {
        let account = self.session().and_then(|s| s.account.clone());
        match sqail_client::entra::SignIn::start(
            Some(&self.ms_tenant),
            Some(&self.ms_client_id),
            account.as_deref(),
        ) {
            Ok(s) => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                self.ms_pending = Some(EntraPending {
                    url: s.url().to_string(),
                    _cancel: tx,
                });
                self.error = None;
                self.test = None;
                Some((s, rx))
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    /// The sign-in for app `client_id` ended.
    pub fn on_signed_in(
        &mut self,
        client_id: String,
        r: Result<sqail_client::entra::SignedIn, String>,
    ) {
        self.ms_pending = None;
        match r {
            Ok(s) => {
                self.error = None;
                self.ms_session = Some(EntraSession {
                    account: s.account,
                    client_id,
                    refresh_token: Some(s.refresh_token),
                });
            }
            Err(e) => self.error = Some(format!("Microsoft Entra sign-in failed: {e}")),
        }
    }

    pub fn on_tested(&mut self, r: Result<TestResult, String>) {
        self.testing = false;
        self.test = Some(r);
    }

    pub fn on_databases(&mut self, key: String, r: Result<Vec<String>, String>) {
        // Ignore a list for settings that have changed since.
        if self.dbs.as_ref().is_some_and(|(k, _)| *k == key) {
            self.dbs = Some((
                key,
                match r {
                    Ok(names) => DbList::Ready(names),
                    Err(e) => DbList::Failed(e),
                },
            ));
        }
    }

    /// What the database list depends on: everything but the database itself.
    fn dbs_key(&self) -> Result<(String, ConnectionInput), String> {
        let input = self.input()?;
        let mut params = input.params.clone();
        match &mut params {
            ConnectionParams::Postgres(p) => p.database.clear(),
            ConnectionParams::Mssql(p) => p.database = None,
            ConnectionParams::Sqlite(_) | ConnectionParams::Other(_) => {}
        }
        Ok((
            format!("{params:?}|{:?}|{:?}", input.password, input.ssl_client_key),
            input,
        ))
    }

    fn input(&self) -> Result<ConnectionInput, String> {
        let port = |default: u16| -> Result<u16, String> {
            if self.port.trim().is_empty() {
                Ok(default)
            } else {
                self.port
                    .trim()
                    .parse()
                    .map_err(|_| "port must be a number".to_string())
            }
        };
        let opt = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
        if self.engine == EngineChoice::Postgres {
            check_pem("CA certificate", &self.pg_root_cert, true)?;
            check_pem("client certificate", &self.pg_client_cert, true)?;
            check_pem("client key", &self.pg_client_key, false)?;
        }
        if self.interactive() && self.session().is_none() {
            return Err("Sign in with Microsoft first".into());
        }
        let params = match self.engine {
            EngineChoice::Postgres => ConnectionParams::Postgres(PostgresParams {
                host: self.host.trim().into(),
                port: port(5432)?,
                database: self.database.trim().into(),
                user: self.user.trim().into(),
                ssl_mode: self.pg_ssl,
                ssl_root_cert: opt(&self.pg_root_cert),
                ssl_client_cert: opt(&self.pg_client_cert),
            }),
            EngineChoice::Mssql => ConnectionParams::Mssql(MssqlParams {
                host: self.host.trim().into(),
                port: port(1433)?,
                instance: opt(&self.ms_instance),
                database: opt(&self.database),
                auth: match self.ms_auth {
                    MsAuthChoice::Sql => MssqlAuth::Sql {
                        user: self.user.trim().into(),
                    },
                    MsAuthChoice::Integrated => MssqlAuth::Integrated,
                    MsAuthChoice::EntraInteractive => MssqlAuth::EntraInteractive {
                        user: self.session().and_then(|s| s.account.clone()),
                        tenant: opt(&self.ms_tenant),
                        client_id: opt(&self.ms_client_id),
                    },
                    MsAuthChoice::EntraPassword => MssqlAuth::EntraPassword {
                        user: self.user.trim().into(),
                        tenant: opt(&self.ms_tenant),
                        client_id: self.ms_pw_client_id.clone(),
                    },
                    MsAuthChoice::EntraServicePrincipal => MssqlAuth::EntraServicePrincipal {
                        tenant: self.ms_tenant.trim().into(),
                        client_id: self.ms_client_id.trim().into(),
                    },
                    MsAuthChoice::EntraManagedIdentity => MssqlAuth::EntraManagedIdentity {
                        client_id: opt(&self.ms_client_id),
                    },
                },
                encrypt: self.ms_encrypt,
                trust_server_certificate: self.ms_trust && self.ms_encrypt != MssqlEncrypt::Strict,
            }),
            EngineChoice::Sqlite => ConnectionParams::Sqlite(SqliteParams {
                path: self.sqlite_path.trim().into(),
                create: self.sqlite_create,
            }),
        };
        let name = if self.name.trim().is_empty() {
            match self.engine {
                EngineChoice::Sqlite => self
                    .sqlite_path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or("sqlite")
                    .to_string(),
                _ => format!("{}/{}", self.host.trim(), self.database.trim()),
            }
        } else {
            self.name.trim().to_string()
        };
        Ok(ConnectionInput {
            name,
            params,
            // Empty field while editing or duplicating = keep the stored password.
            password: if self.interactive() {
                self.session().and_then(|s| s.refresh_token.clone())
            } else if self.password.is_empty() && self.secret_source().is_some() {
                None
            } else {
                Some(self.password.clone())
            },
            ssl_client_key: self.ssl_client_key()?,
            read_only: self.read_only,
            confirm_writes: Some(self.confirm_writes),
            color: self.color.clone(),
            environment: opt(&self.environment),
            folder: opt(&self.folder),
        })
    }

    /// `None` keeps a stored key. `Some("")` clears it.
    fn ssl_client_key(&self) -> Result<Option<String>, String> {
        if self.engine != EngineChoice::Postgres {
            return Ok(None);
        }
        if !self.pg_client_key.is_empty() {
            return Ok(Some(self.pg_client_key.clone()));
        }
        if self.pg_client_cert.trim().is_empty() {
            return Ok(self.has_ssl_client_key.then(String::new));
        }
        if self.secret_source().is_some() && self.has_ssl_client_key && !self.pg_key_cleared {
            return Ok(None);
        }
        Err("Choose the private key for the client certificate".into())
    }

    pub fn set_cert(&mut self, kind: PgCertKind, name: String, pem: String) {
        let pem = pem.trim().to_string();
        let label = match kind {
            PgCertKind::Root => "CA certificate",
            PgCertKind::Client => "client certificate",
            PgCertKind::Key => "client key",
        };
        if let Err(e) = check_pem(label, &pem, !matches!(kind, PgCertKind::Key)) {
            self.error = Some(e);
            return;
        }
        match kind {
            PgCertKind::Root => {
                self.pg_root_cert = pem;
                self.pg_root_name = name;
            }
            PgCertKind::Client => {
                self.pg_client_cert = pem;
                self.pg_client_cert_name = name;
            }
            PgCertKind::Key => {
                self.pg_client_key = pem;
                self.pg_client_key_name = name;
                self.pg_key_cleared = false;
            }
        }
        self.test = None;
        self.error = None;
    }
}

fn ssl_label(mode: PgSslMode) -> &'static str {
    match mode {
        PgSslMode::Disable => "disable",
        PgSslMode::Prefer => "prefer",
        PgSslMode::Require => "require",
        PgSslMode::VerifyCa => "verify-ca",
        PgSslMode::VerifyFull => "verify-full",
    }
}

/// `name (copy)`, or `name (copy 2)`, … when that is taken.
fn copy_name(name: &str, taken: &[&str]) -> String {
    (1..)
        .map(|n| match n {
            1 => format!("{name} (copy)"),
            n => format!("{name} (copy {n})"),
        })
        .find(|c| !taken.contains(&c.as_str()))
        .unwrap_or_default()
}

fn check_pem(label: &str, pem: &str, certificate: bool) -> Result<(), String> {
    let pem = pem.trim();
    if pem.is_empty() {
        return Ok(());
    }
    if pem.len() > 64 * 1024 {
        return Err(format!("{label} is larger than 64 KiB"));
    }
    if !certificate && pem.contains("ENCRYPTED") {
        return Err(format!(
            "{label} is encrypted; sqail needs an unencrypted PEM private key"
        ));
    }
    let marker = if certificate {
        "BEGIN CERTIFICATE"
    } else {
        "PRIVATE KEY"
    };
    if !pem.contains(marker) {
        return Err(format!(
            "{label} is not a PEM {}",
            if certificate {
                "certificate"
            } else {
                "private key"
            }
        ));
    }
    Ok(())
}

fn cert_row(ui: &mut egui::Ui, form: &mut ConnForm, kind: PgCertKind) {
    let (label, pem_set, name, stored, hover, choose, clear) = match kind {
        PgCertKind::Root => (
            "CA certificate",
            !form.pg_root_cert.trim().is_empty(),
            form.pg_root_name.clone(),
            false,
            "PEM of the CA that signed the server. Used with verify-ca and verify-full, instead of the system trust store.",
            "Choose CA",
            "Clear CA",
        ),
        PgCertKind::Client => (
            "Client certificate",
            !form.pg_client_cert.trim().is_empty(),
            form.pg_client_cert_name.clone(),
            false,
            "PEM, leaf first. For servers that require a client certificate.",
            "Choose certificate",
            "Clear certificate",
        ),
        PgCertKind::Key => (
            "Client key",
            !form.pg_client_key.is_empty(),
            form.pg_client_key_name.clone(),
            form.has_ssl_client_key && !form.pg_key_cleared,
            "Unencrypted PEM private key (PKCS#8, PKCS#1 or SEC1) matching the client certificate.",
            "Choose key",
            "Clear key",
        ),
    };
    let status = if !name.is_empty() {
        name
    } else if pem_set || stored {
        "stored".into()
    } else {
        "not set".into()
    };
    let l = ui.label(label);
    ui.horizontal(|ui| {
        ui.label(status).labelled_by(l.id).on_hover_text(hover);
        if ui.button(choose).clicked() {
            form.pick = Some(kind);
        }
        if (pem_set || stored) && ui.button(clear).clicked() {
            match kind {
                PgCertKind::Root => {
                    form.pg_root_cert.clear();
                    form.pg_root_name.clear();
                }
                PgCertKind::Client => {
                    form.pg_client_cert.clear();
                    form.pg_client_cert_name.clear();
                }
                PgCertKind::Key => {
                    form.pg_client_key.clear();
                    form.pg_client_key_name.clear();
                    form.pg_key_cleared = true;
                }
            }
            form.test = None;
        }
    });
    ui.end_row();
}

/// The ⏷ list next to Database. Returns whether to fetch the list.
fn database_menu(ui: &mut egui::Ui, form: &mut ConnForm) -> bool {
    ui.set_min_width(220.0);
    let key = match form.dbs_key() {
        Ok((key, _)) => key,
        Err(e) => {
            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e);
            return false;
        }
    };
    let Some((_, list)) = form.dbs.as_ref().filter(|(k, _)| *k == key) else {
        // Never fetched, or the settings changed since.
        ui.spinner();
        return true;
    };
    let mut refresh = false;
    match list {
        DbList::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading databases…");
            });
        }
        DbList::Failed(e) => {
            ui.set_max_width(360.0);
            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e.as_str());
            refresh = ui.button("Try again").clicked();
        }
        DbList::Ready(names) if names.is_empty() => {
            ui.label("No databases found for this login.");
        }
        DbList::Ready(names) => {
            let mut picked = None;
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for name in names {
                        if ui
                            .selectable_label(form.database == *name, name.as_str())
                            .clicked()
                        {
                            picked = Some(name.clone());
                        }
                    }
                });
            if let Some(name) = picked {
                form.database = name;
                ui.close();
            }
            ui.separator();
            refresh = ui.button("Refresh").clicked();
        }
    }
    refresh
}

/// Sign-in state and button. Returns whether to start a sign-in.
fn sign_in_row(ui: &mut egui::Ui, form: &mut ConnForm) -> bool {
    let mut start = false;
    ui.label("Account");
    ui.horizontal(|ui| {
        if let Some(p) = &form.ms_pending {
            ui.spinner();
            ui.label("Waiting for your browser…");
            if ui
                .button("Copy link")
                .on_hover_text("If no browser opened: open this link on this computer")
                .clicked()
            {
                ui.ctx().copy_text(p.url.clone());
            }
            if ui.button("Stop").clicked() {
                form.ms_pending = None;
            }
        } else {
            let button = match form.session() {
                Some(s) => {
                    ui.label(match &s.account {
                        Some(a) => format!("Signed in as {a}"),
                        None => "Signed in".into(),
                    });
                    "Sign in again…"
                }
                None => "Sign in with Microsoft…",
            };
            start = ui
                .button(button)
                .on_hover_text(
                    "Opens your browser, where Microsoft asks for MFA if your account needs it. \
                     Everyone who may use this connection works as this account.",
                )
                .clicked();
        }
    });
    ui.end_row();
    start
}

fn connection_form(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::Connection(form) = &mut app.dialog else {
        return;
    };
    let mut close = false;
    let mut test = false;
    let mut want_dbs = false;
    let mut sign_in = false;
    let mut save = false;
    let mut discard = false;
    let before = form.engine;
    let fields = form.fields();
    let changed = *form.baseline.get_or_insert_with(|| fields.clone()) != fields;

    let resp = Modal::new(Id::unique("conn_form")).show(ctx, |ui| {
        ui.set_width(560.0);
        ui.heading(if form.editing.is_some() {
            "Edit connection"
        } else if form.copy_of.is_some() {
            "Duplicate connection"
        } else {
            "New connection"
        });
        ui.add_space(4.0);
        // The certificate rows make this taller than a short window. Keep
        // Test and Save on screen.
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().content_rect().height() - 180.0).max(240.0))
            .show(ui, |ui| {
                egui::Grid::new("conn_grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Engine");
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut form.engine,
                                EngineChoice::Postgres,
                                "PostgreSQL",
                            );
                            ui.selectable_value(
                                &mut form.engine,
                                EngineChoice::Mssql,
                                "SQL Server",
                            );
                            ui.selectable_value(&mut form.engine, EngineChoice::Sqlite, "SQLite");
                        });
                        ui.end_row();
                        let l = ui.label("Name");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.name)
                                .hint_text("defaults to host/database")
                                .desired_width(320.0),
                        )
                        .labelled_by(l.id);
                        ui.end_row();

                        match form.engine {
                            EngineChoice::Postgres | EngineChoice::Mssql => {
                                let host = ui.label("Host");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut form.host)
                                            .desired_width(230.0),
                                    )
                                    .labelled_by(host.id);
                                    let l = ui.label("Port");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut form.port)
                                            .desired_width(60.0),
                                    )
                                    .labelled_by(l.id);
                                });
                                ui.end_row();
                                if form.engine == EngineChoice::Mssql {
                                    let l = ui.label("Instance");
                                    ui.add(
                                egui::TextEdit::singleline(&mut form.ms_instance)
                                    .hint_text("optional, e.g. SQLEXPRESS")
                                    .desired_width(320.0),
                            )
                            .labelled_by(l.id)
                            .on_hover_text(
                                "Named instance: its port is looked up via SQL Browser (UDP 1434) \
                                 while Port is 1433. Enter the instance's real port instead to \
                                 connect directly. The host field also accepts SERVER\\INSTANCE \
                                 and SERVER,PORT.",
                            );
                                    ui.end_row();
                                }
                                let l = ui.label("Database");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut form.database)
                                            .desired_width(290.0),
                                    )
                                    .labelled_by(l.id);
                                    ui.menu_button("⏷", |ui| {
                                        want_dbs = database_menu(ui, form);
                                    })
                                    .response
                                    .on_hover_text(
                                        "Choose from the databases this login can access",
                                    );
                                });
                                ui.end_row();
                                if form.engine == EngineChoice::Mssql {
                                    let l = ui.label("Authentication");
                                    egui::ComboBox::from_id_salt("ms_auth")
                                .selected_text(form.ms_auth.label())
                                .width(320.0)
                                .show_ui(ui, |ui| {
                                    for a in MsAuthChoice::ALL {
                                        ui.selectable_value(&mut form.ms_auth, a, a.label());
                                    }
                                })
                                .response
                                .labelled_by(l.id)
                                .on_hover_text(
                                    "Azure SQL: a SQL login, or Microsoft Entra ID. MFA signs you in \
                                     with your browser; the other Entra methods sign in on the \
                                     service host. Managed identity only works when sqail-service \
                                     runs on Azure.",
                                );
                                    ui.end_row();
                                    let tenant = match form.ms_auth {
                                        MsAuthChoice::EntraServicePrincipal => Some("required"),
                                        MsAuthChoice::EntraInteractive
                                        | MsAuthChoice::EntraPassword => {
                                            Some("optional, e.g. contoso.com")
                                        }
                                        _ => None,
                                    };
                                    if let Some(hint) = tenant {
                                        let l = ui.label("Tenant");
                                        ui.add(
                                            egui::TextEdit::singleline(&mut form.ms_tenant)
                                                .hint_text(hint)
                                                .desired_width(320.0),
                                        )
                                        .labelled_by(l.id)
                                        .on_hover_text("Directory (tenant) ID or domain");
                                        ui.end_row();
                                    }
                                    let client_id = match form.ms_auth {
                                        MsAuthChoice::EntraServicePrincipal => {
                                            Some("application ID")
                                        }
                                        MsAuthChoice::EntraInteractive => {
                                            Some("optional: your own app registration")
                                        }
                                        MsAuthChoice::EntraManagedIdentity => {
                                            Some("optional: a user-assigned identity")
                                        }
                                        _ => None,
                                    };
                                    if let Some(hint) = client_id {
                                        let l = ui.label("Client ID");
                                        ui.add(
                                            egui::TextEdit::singleline(&mut form.ms_client_id)
                                                .hint_text(hint)
                                                .desired_width(320.0),
                                        )
                                        .labelled_by(l.id);
                                        ui.end_row();
                                    }
                                }
                                if form.interactive() {
                                    sign_in = sign_in_row(ui, form);
                                }
                                let ms =
                                    (form.engine == EngineChoice::Mssql).then_some(form.ms_auth);
                                if ms.is_none_or(MsAuthChoice::uses_user) {
                                    let l = ui.label("User");
                                    let hint = if ms == Some(MsAuthChoice::EntraPassword) {
                                        "user@contoso.com"
                                    } else {
                                        ""
                                    };
                                    ui.add(
                                        egui::TextEdit::singleline(&mut form.user)
                                            .hint_text(hint)
                                            .desired_width(320.0),
                                    )
                                    .labelled_by(l.id);
                                    ui.end_row();
                                }
                                if ms.is_none_or(MsAuthChoice::uses_password) {
                                    let pw_label = ui.label(
                                        if ms == Some(MsAuthChoice::EntraServicePrincipal) {
                                            "Client secret"
                                        } else {
                                            "Password"
                                        },
                                    );
                                    let hint = match (form.has_password, form.copy_of) {
                                        (false, _) => "",
                                        (true, None) => "unchanged",
                                        (true, Some(_)) => "copied from the original",
                                    };
                                    ui.add(
                                        egui::TextEdit::singleline(&mut form.password)
                                            .password(true)
                                            .hint_text(hint)
                                            .desired_width(320.0),
                                    )
                                    .labelled_by(pw_label.id);
                                    ui.end_row();
                                }
                                if form.engine == EngineChoice::Postgres {
                                    ui.label("SSL mode");
                                    egui::ComboBox::from_id_salt("pg_ssl")
                                .selected_text(ssl_label(form.pg_ssl))
                                .show_ui(ui, |ui| {
                                    for m in [
                                        PgSslMode::Disable,
                                        PgSslMode::Prefer,
                                        PgSslMode::Require,
                                        PgSslMode::VerifyCa,
                                        PgSslMode::VerifyFull,
                                    ] {
                                        ui.selectable_value(&mut form.pg_ssl, m, ssl_label(m));
                                    }
                                })
                                .response
                                .on_hover_text(
                                    "prefer tries TLS without checking the certificate. require \
                                     demands TLS. verify-ca checks the CA. verify-full also checks \
                                     the host name.",
                                );
                                    ui.end_row();
                                    cert_row(ui, form, PgCertKind::Root);
                                    cert_row(ui, form, PgCertKind::Client);
                                    cert_row(ui, form, PgCertKind::Key);
                                } else {
                                    ui.label("Encryption");
                                    ui.horizontal(|ui| {
                                        egui::ComboBox::from_id_salt("ms_enc")
                                            .selected_text(format!("{:?}", form.ms_encrypt))
                                            .show_ui(ui, |ui| {
                                                for m in [
                                                    MssqlEncrypt::Strict,
                                                    MssqlEncrypt::Required,
                                                    MssqlEncrypt::On,
                                                    MssqlEncrypt::Off,
                                                ] {
                                                    ui.selectable_value(
                                                        &mut form.ms_encrypt,
                                                        m,
                                                        format!("{m:?}"),
                                                    );
                                                }
                                            })
                                            .response
                                            .on_hover_text(
                                                "Strict: TDS 8.0, for Azure SQL and SQL Server 2022 or \
                                                 later. TLS from the first byte, and the server \
                                                 certificate is always checked. Required: always TLS.",
                                            );
                                        let strict = form.ms_encrypt == MssqlEncrypt::Strict;
                                        let mut trust = form.ms_trust && !strict;
                                        if ui
                                            .add_enabled(
                                                !strict,
                                                egui::Checkbox::new(
                                                    &mut trust,
                                                    "Trust server certificate",
                                                ),
                                            )
                                            .on_disabled_hover_text(
                                                "Strict always checks the certificate",
                                            )
                                            .changed()
                                        {
                                            form.ms_trust = trust;
                                        }
                                    });
                                    ui.end_row();
                                }
                            }
                            EngineChoice::Sqlite => {
                                let l = ui.label("Database file");
                                ui.add(
                                    egui::TextEdit::singleline(&mut form.sqlite_path)
                                        .hint_text("absolute path on the service host")
                                        .desired_width(320.0),
                                )
                                .labelled_by(l.id);
                                ui.end_row();
                                ui.label("");
                                ui.checkbox(
                                    &mut form.sqlite_create,
                                    "Create the file if it does not exist",
                                );
                                ui.end_row();
                            }
                        }

                        ui.label("Environment");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.environment)
                                    .hint_text("dev, test, prod…")
                                    .desired_width(120.0),
                            );
                            let l = ui.label("Folder");
                            ui.add(
                                egui::TextEdit::singleline(&mut form.folder).desired_width(120.0),
                            )
                            .labelled_by(l.id);
                        });
                        ui.end_row();
                        ui.label("Colour");
                        ui.horizontal(|ui| {
                            if ui.selectable_label(form.color.is_none(), "none").clicked() {
                                form.color = None;
                            }
                            for (name, hex) in theme::CONNECTION_COLORS {
                                let c = theme::parse_hex(hex).unwrap_or(Color32::GRAY);
                                let selected = form.color.as_deref() == Some(*hex);
                                let text = RichText::new("●").color(c).size(18.0);
                                if ui
                                    .add(egui::Button::new(text).frame(selected))
                                    .on_hover_text(*name)
                                    .clicked()
                                {
                                    form.color = Some(hex.to_string());
                                }
                            }
                        });
                        ui.end_row();
                        ui.label("");
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut form.read_only, "Read-only");
                            ui.checkbox(&mut form.confirm_writes, "Confirm writes")
                                .on_hover_text(
                                    "Ask before running anything that may write, and tint the \
                                     toolbar in the connection's colour",
                                );
                        });
                        ui.end_row();
                    });
            });

        ui.add_space(6.0);
        match &form.test {
            Some(Ok(r)) if r.ok => {
                ui.colored_label(
                    Color32::from_rgb(0x3c, 0xb3, 0x71),
                    format!(
                        "Connected in {} ms — {}",
                        r.latency_ms,
                        r.server_version
                            .as_deref()
                            .unwrap_or("")
                            .lines()
                            .next()
                            .unwrap_or("")
                    ),
                );
            }
            Some(Ok(r)) => {
                ui.colored_label(
                    Color32::from_rgb(0xd6, 0x45, 0x45),
                    r.error.clone().unwrap_or_default(),
                );
            }
            Some(Err(e)) => {
                ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e);
            }
            None => {}
        }
        if let Some(e) = &form.error {
            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e);
        }
        ui.separator();
        if form.confirm_discard {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Discard your changes to this connection?").strong());
                if ui
                    .button(RichText::new("Discard").color(Color32::from_rgb(0xd6, 0x45, 0x45)))
                    .clicked()
                {
                    discard = true;
                }
                if ui.button("Keep editing").clicked() {
                    form.confirm_discard = false;
                }
            });
            ui.separator();
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!form.testing, egui::Button::new("Test"))
                .clicked()
            {
                test = true;
            }
            if form.testing {
                ui.spinner();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !form.saving,
                        egui::Button::new(RichText::new("Save").strong()),
                    )
                    .clicked()
                {
                    save = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
    });
    // Esc closes; a click beside the form does not (it would lose the input).
    if resp.should_close() && !resp.backdrop_response.clicked() {
        close = true;
    }
    if close && changed && !form.confirm_discard {
        form.confirm_discard = true;
        close = false;
    } else if close && form.confirm_discard {
        close = false; // already asking: Esc again doesn't discard
    }
    close |= discard;
    if form.engine != before {
        form.port = match form.engine {
            EngineChoice::Postgres => "5432".into(),
            EngineChoice::Mssql => "1433".into(),
            EngineChoice::Sqlite => String::new(),
        };
        form.test = None;
    }
    if !form.interactive() {
        form.ms_pending = None;
    }
    if sign_in && let Some((pending, cancelled)) = form.start_sign_in() {
        ctx.open_url(egui::OpenUrl::new_tab(pending.url()));
        let nonce = form.nonce;
        let client_id = form.ms_client_id.trim().to_string();
        app.worker.spawn(|sink| async move {
            tokio::select! {
                result = pending.finish() => sink.send(Msg::EntraSignedIn {
                    form: nonce,
                    client_id,
                    result,
                }),
                _ = cancelled => {}
            }
        });
    }

    let Some(client) = app.service.client.clone() else {
        return;
    };
    if want_dbs {
        match form.dbs_key() {
            Err(e) => form.dbs = Some((String::new(), DbList::Failed(e))),
            Ok((key, input)) => {
                form.dbs = Some((key.clone(), DbList::Loading));
                // Editing without retyping the password: use the stored one.
                let secret_from = form
                    .secret_source()
                    .filter(|_| input.password.is_none() && form.has_stored_secret());
                let client = client.clone();
                app.worker.run(async move {
                    let r = client.databases_unsaved(&input, secret_from).await;
                    Msg::ConnDatabases(
                        key,
                        r.map(|v| v.into_iter().map(|d| d.name).collect())
                            .map_err(|e| e.to_string()),
                    )
                });
            }
        }
    }
    if test || save {
        match form.input() {
            Err(e) => form.error = Some(e),
            Ok(input) if test => {
                form.testing = true;
                form.test = None;
                form.error = None;
                // Omitted password or client key: the service still has them.
                let secret_from = form.secret_source().filter(|_| {
                    (input.password.is_none() && form.has_stored_secret())
                        || (input.ssl_client_key.is_none() && form.has_ssl_client_key)
                });
                let form_id = form.nonce;
                app.worker.run(async move {
                    let r = client.test_unsaved(&input, secret_from).await;
                    Msg::ConnTested {
                        form: form_id,
                        result: r.map_err(|e| e.to_string()),
                    }
                });
            }
            Ok(input) => {
                form.saving = true;
                form.error = None;
                let editing = form.editing;
                let copy_of = form.copy_of;
                app.worker.run(async move {
                    let r = match editing {
                        Some(id) => client.update_connection(id, &input).await,
                        None => client.create_connection_from(&input, copy_of).await,
                    };
                    Msg::ConnSaved(r.map_err(|e| e.to_string()))
                });
            }
        }
    }
    let kind = form.pick.take();
    if close {
        app.dialog = Dialog::None;
        return;
    }
    let Some(kind) = kind else {
        return;
    };
    let form_id = form.nonce;
    app.worker.run(async move {
        let picked = rfd::AsyncFileDialog::new()
            .add_filter("PEM", &["pem", "crt", "cer", "key"])
            .add_filter("All files", &["*"])
            .pick_file()
            .await;
        let result = match picked {
            None => None,
            Some(file) => {
                let name = file.file_name();
                let path = file.path().to_path_buf();
                Some(match std::fs::metadata(&path).map(|m| m.len()) {
                    Ok(len) if len > 64 * 1024 => {
                        Err("that file is larger than 64 KiB".to_string())
                    }
                    _ => std::fs::read_to_string(&path)
                        .map(|pem| (name, pem))
                        .map_err(|e| e.to_string()),
                })
            }
        };
        Msg::ConnCertPicked {
            form: form_id,
            kind,
            result,
        }
    });
}

// -------------------------------------------------------- azure discovery --

/// Databases found in Azure with a connection's Entra ID identity, to add
/// as connections.
pub struct DiscoverForm {
    pub source: Uuid,
    source_name: String,
    found: Option<Result<AzureDiscovery, String>>,
    /// Parallel to the discovered databases.
    picked: Vec<bool>,
    filter: String,
    folder: String,
    pub saving: bool,
    pub error: Option<String>,
}

impl DiscoverForm {
    pub fn new(source: &Connection) -> Self {
        Self {
            source: source.id,
            source_name: source.name.clone(),
            found: None,
            picked: Vec::new(),
            filter: String::new(),
            folder: "Azure".into(),
            saving: false,
            error: None,
        }
    }

    pub fn on_discovered(&mut self, r: Result<AzureDiscovery, String>, existing: &[Connection]) {
        if let Ok(d) = &r {
            self.picked = d
                .databases
                .iter()
                .map(|db| !already_added(db, existing))
                .collect();
        }
        self.found = Some(r);
    }

    fn subscription_name<'a>(d: &'a AzureDiscovery, id: &'a str) -> &'a str {
        d.subscriptions
            .iter()
            .find(|s| s.id == id)
            .map_or(id, |s| s.name.as_str())
    }

    fn matches(&self, d: &AzureDiscovery, db: &AzureDatabase) -> bool {
        let f = self.filter.trim().to_lowercase();
        f.is_empty()
            || [
                db.database.as_str(),
                db.server.as_str(),
                db.resource_group.as_str(),
                Self::subscription_name(d, &db.subscription_id),
                db.kind.label(),
            ]
            .iter()
            .any(|s| s.to_lowercase().contains(&f))
    }
}

/// A connection to this database (same engine, host and database) exists.
fn already_added(db: &AzureDatabase, existing: &[Connection]) -> bool {
    existing.iter().any(|c| match &c.params {
        ConnectionParams::Mssql(p) => {
            db.kind.engine() == sqail_client::proto::Engine::Mssql
                && p.host.eq_ignore_ascii_case(&db.host)
                && p.database
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(&db.database))
        }
        ConnectionParams::Postgres(p) => {
            db.kind.engine() == sqail_client::proto::Engine::Postgres
                && p.host.eq_ignore_ascii_case(&db.host)
                && p.database == db.database
        }
        ConnectionParams::Sqlite(_) | ConnectionParams::Other(_) => false,
    })
}

/// The profile for a discovered database, and the saved profile to copy the
/// secret from. SQL Server databases sign in like `source`; PostgreSQL ones
/// get the server's admin login and need a password before they connect.
pub fn discovered_input(
    db: &AzureDatabase,
    source: &Connection,
    folder: Option<String>,
) -> (ConnectionInput, Option<Uuid>) {
    let (params, secret_from) = match (&source.params, db.kind.engine()) {
        (ConnectionParams::Mssql(src), sqail_client::proto::Engine::Mssql) => (
            ConnectionParams::Mssql(MssqlParams {
                host: db.host.clone(),
                port: db.port,
                instance: None,
                database: Some(db.database.clone()),
                auth: src.auth.clone(),
                encrypt: MssqlEncrypt::Required,
                trust_server_certificate: false,
            }),
            (src.auth.uses_password() && source.has_password).then_some(source.id),
        ),
        _ => (
            ConnectionParams::Postgres(PostgresParams {
                host: db.host.clone(),
                port: db.port,
                database: db.database.clone(),
                user: db.admin_login.clone().unwrap_or_default(),
                ssl_mode: PgSslMode::Require,
                ssl_root_cert: None,
                ssl_client_cert: None,
            }),
            None,
        ),
    };
    let input = ConnectionInput {
        name: format!("{}/{}", db.server, db.database),
        params,
        password: None,
        ssl_client_key: None,
        read_only: source.read_only,
        confirm_writes: Some(source.confirm_writes),
        color: source.color.clone(),
        environment: source.environment.clone(),
        folder,
    };
    (input, secret_from)
}

fn azure_discover(ctx: &egui::Context, app: &mut SqailApp) {
    let connections = app.service.connections.clone();
    let Dialog::AzureDiscover(form) = &mut app.dialog else {
        return;
    };
    let mut close = false;
    let mut add = false;
    let resp = Modal::new(Id::unique("azure_discover")).show(ctx, |ui| {
        ui.set_width(760.0);
        ui.heading("Discover Azure databases");
        ui.label(
            RichText::new(format!(
                "Azure SQL, SQL Managed Instance and PostgreSQL databases in the \
                 subscriptions that “{}” can read.",
                form.source_name
            ))
            .weak(),
        );
        ui.add_space(6.0);
        match &form.found {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Asking Azure Resource Manager…");
                });
            }
            Some(Err(e)) => {
                ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e);
                ui.label(
                    RichText::new(
                        "The identity needs the Reader role (or another role that can list \
                         the servers) on the subscriptions.",
                    )
                    .weak(),
                );
            }
            Some(Ok(d)) => {
                let d = d.clone();
                discovered_list(ui, form, &d, &connections);
            }
        }
        if let Some(e) = &form.error {
            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let n = form.picked.iter().filter(|p| **p).count();
            let ready = matches!(form.found, Some(Ok(_))) && n > 0 && !form.saving;
            let s = if n == 1 { "" } else { "s" };
            if ui
                .add_enabled(ready, egui::Button::new(format!("Add {n} connection{s}")))
                .clicked()
            {
                add = true;
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
            if form.saving {
                ui.spinner();
            }
        });
    });
    if resp.should_close() && !form.saving {
        close = true;
    }
    if close {
        app.dialog = Dialog::None;
        return;
    }
    if !add {
        return;
    }
    let (Some(client), Some(source), Some(Ok(d))) = (
        app.service.client.clone(),
        app.service.connection(form.source).cloned(),
        &form.found,
    ) else {
        return;
    };
    let folder = Some(form.folder.trim().to_string()).filter(|f| !f.is_empty());
    let inputs: Vec<_> = d
        .databases
        .iter()
        .zip(&form.picked)
        .filter(|(db, picked)| **picked && !already_added(db, &connections))
        .map(|(db, _)| discovered_input(db, &source, folder.clone()))
        .collect();
    form.saving = true;
    form.error = None;
    app.worker.run(async move {
        let mut added = 0;
        let mut errors = Vec::new();
        for (input, secret_from) in inputs {
            match client.create_connection_from(&input, secret_from).await {
                Ok(_) => added += 1,
                Err(e) => errors.push(format!("{}: {e}", input.name)),
            }
        }
        Msg::AzureAdded { added, errors }
    });
}

fn discovered_list(
    ui: &mut egui::Ui,
    form: &mut DiscoverForm,
    d: &AzureDiscovery,
    connections: &[Connection],
) {
    if !d.warnings.is_empty() {
        egui::CollapsingHeader::new(
            RichText::new(format!("{} warning(s)", d.warnings.len()))
                .color(Color32::from_rgb(0xe6, 0xa2, 0x3c)),
        )
        .id_salt("azure_warnings")
        .show(ui, |ui| {
            for w in &d.warnings {
                ui.label(RichText::new(w).small());
            }
        });
    }
    if d.databases.is_empty() {
        ui.label(RichText::new("No databases found.").weak());
        return;
    }
    ui.horizontal(|ui| {
        let l = ui.label("Filter");
        ui.add(
            egui::TextEdit::singleline(&mut form.filter)
                .hint_text("database, server, resource group…")
                .desired_width(300.0),
        )
        .labelled_by(l.id);
        let visible: Vec<usize> = (0..d.databases.len())
            .filter(|&i| {
                form.matches(d, &d.databases[i]) && !already_added(&d.databases[i], connections)
            })
            .collect();
        if ui.small_button("Select all").clicked() {
            for &i in &visible {
                form.picked[i] = true;
            }
        }
        if ui.small_button("Select none").clicked() {
            for &i in &visible {
                form.picked[i] = false;
            }
        }
    });
    egui::ScrollArea::vertical()
        .max_height((ui.ctx().content_rect().height() - 320.0).clamp(160.0, 420.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("azure_dbs")
                .num_columns(5)
                .striped(true)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    for h in [
                        "Database",
                        "Server",
                        "Type",
                        "Resource group",
                        "Subscription",
                    ] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for (i, db) in d.databases.iter().enumerate() {
                        if !form.matches(d, db) {
                            continue;
                        }
                        if already_added(db, connections) {
                            ui.add_enabled(false, egui::Checkbox::new(&mut true, &db.database))
                                .on_disabled_hover_text("Already a connection");
                        } else {
                            ui.checkbox(&mut form.picked[i], &db.database);
                        }
                        ui.label(&db.server).on_hover_text(&db.host);
                        ui.label(db.kind.label());
                        ui.label(&db.resource_group);
                        ui.label(DiscoverForm::subscription_name(d, &db.subscription_id));
                        ui.end_row();
                    }
                });
        });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let l = ui.label("Add to folder");
        ui.add(egui::TextEdit::singleline(&mut form.folder).desired_width(200.0))
            .labelled_by(l.id);
    });
    if d.databases
        .iter()
        .any(|db| db.kind == AzureServerKind::PostgresFlexible)
    {
        ui.label(
            RichText::new(
                "SQL Server databases sign in like this connection. PostgreSQL databases get \
                 the server's admin login: edit them to set a password.",
            )
            .weak(),
        );
    }
}

// ---------------------------------------------------------- confirmations --

fn confirm_delete(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::ConfirmDelete(id, name) = &app.dialog else {
        return;
    };
    let (id, name) = (*id, name.clone());
    let mut decision = None;
    let resp = Modal::new(Id::unique("confirm_delete")).show(ctx, |ui| {
        ui.heading("Delete connection?");
        ui.label(format!(
            "“{name}” will be removed from the service for everyone using it."
        ));
        ui.horizontal(|ui| {
            if ui
                .button(RichText::new("Delete").color(Color32::from_rgb(0xd6, 0x45, 0x45)))
                .clicked()
            {
                decision = Some(true);
            }
            if ui.button("Cancel").clicked() {
                decision = Some(false);
            }
        });
    });
    if resp.should_close() {
        decision = Some(false);
    }
    match decision {
        Some(true) => {
            app.dialog = Dialog::None;
            if let Some(client) = app.service.client.clone() {
                app.worker.run(async move {
                    Msg::ConnDeleted(
                        client
                            .delete_connection(id)
                            .await
                            .map(|_| id)
                            .map_err(|e| e.to_string()),
                    )
                });
            }
        }
        Some(false) => app.dialog = Dialog::None,
        None => {}
    }
}

// ------------------------------------------------------------ confirm run --

/// Statements listed in the dialog, and characters shown of each.
const CONFIRM_LISTED: usize = 20;
const CONFIRM_CHARS: usize = 1_000;

/// Asks before `sql` runs in a tab.
pub struct ConfirmRun {
    tab: u64,
    connection: Uuid,
    /// The connection's name, with its environment.
    target: String,
    color: Option<Color32>,
    sql: String,
    /// The first [`CONFIRM_LISTED`]: why, and the statement.
    listed: Vec<(&'static str, String)>,
    more: usize,
    /// *Cancel* got the focus, so a stray Enter doesn't run anything.
    focused: bool,
}

impl ConfirmRun {
    pub fn new(
        tab: u64,
        c: &Connection,
        sql: String,
        findings: &[crate::sql::confirm::Finding],
    ) -> Self {
        let listed: Vec<_> = findings
            .iter()
            .take(CONFIRM_LISTED)
            .map(|f| {
                let text = &sql[f.range.clone()];
                let shown = match text.char_indices().nth(CONFIRM_CHARS) {
                    Some((end, _)) => format!("{} …", &text[..end]),
                    None => text.to_string(),
                };
                (f.risk.describe(), shown)
            })
            .collect();
        Self {
            tab,
            connection: c.id,
            target: match &c.environment {
                Some(env) => format!("{} · {env}", c.name),
                None => c.name.clone(),
            },
            color: c.color.as_deref().and_then(theme::parse_hex),
            more: findings.len() - listed.len(),
            listed,
            sql,
            focused: false,
        }
    }
}

fn confirm_run(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::ConfirmRun(d) = &mut app.dialog else {
        return;
    };
    let red = Color32::from_rgb(0xd6, 0x45, 0x45);
    let mut decision = None;
    let resp = Modal::new(Id::unique("confirm_run")).show(ctx, |ui| {
        ui.set_width(560.0);
        ui.heading("Run this?");
        ui.horizontal(|ui| {
            ui.label("On");
            if let Some(color) = d.color {
                ui.label(RichText::new("●").color(color));
            }
            ui.label(RichText::new(&d.target).strong());
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for (why, statement) in &d.listed {
                    ui.colored_label(red, *why);
                    ui.add(egui::Label::new(RichText::new(statement).monospace()).wrap());
                    ui.add_space(6.0);
                }
                if d.more > 0 {
                    ui.label(format!("… and {} more", d.more));
                }
            });
        ui.label(
            RichText::new("Everything you started runs, not only what is listed here.")
                .small()
                .weak(),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Run anyway").color(red)).clicked() {
                decision = Some(true);
            }
            let cancel = ui.button("Cancel");
            if !d.focused {
                cancel.request_focus();
                d.focused = true;
            }
            if cancel.clicked() {
                decision = Some(false);
            }
        });
    });
    if resp.should_close() {
        decision = Some(false);
    }
    let Some(run) = decision else {
        return;
    };
    let Dialog::ConfirmRun(d) = std::mem::take(&mut app.dialog) else {
        return;
    };
    // The tab may have closed or moved to another connection meanwhile.
    let Some(idx) = app
        .tab_index(d.tab)
        .filter(|&i| app.tabs[i].connection == Some(d.connection))
    else {
        return;
    };
    let editor = app.tabs[idx].editor_id();
    ctx.memory_mut(|m| m.request_focus(editor));
    if run {
        app.run_confirmed(idx, d.sql);
    }
}

fn confirm_close(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::ConfirmClose(id) = app.dialog else {
        return;
    };
    // The tab closed meanwhile (e.g. an earlier save-and-close finished).
    let Some(idx) = app.tab_index(id) else {
        app.dialog = Dialog::None;
        return;
    };
    let title = app.tabs[idx].title.clone();
    let mut decision = None;
    let resp = Modal::new(Id::unique("confirm_close")).show(ctx, |ui| {
        ui.heading("Unsaved changes");
        ui.label(format!("“{title}” has unsaved changes."));
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                decision = Some(0);
            }
            if ui.button("Discard").clicked() {
                decision = Some(1);
            }
            if ui.button("Cancel").clicked() {
                decision = Some(2);
            }
        });
    });
    if resp.should_close() {
        decision = Some(2);
    }
    match decision {
        Some(0) => {
            app.dialog = Dialog::None;
            app.save_and_close_tab(idx);
        }
        Some(1) => {
            app.dialog = Dialog::None;
            app.close_tab(idx);
        }
        Some(_) => app.dialog = Dialog::None,
        None => {}
    }
}

fn save_snippet(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::SaveSnippet { name, sql } = &mut app.dialog else {
        return;
    };
    let mut decision = None;
    let resp = Modal::new(Id::unique("save_snippet")).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.heading("Save snippet");
        let l = ui.label("Snippet name");
        let field = ui
            .add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY))
            .labelled_by(l.id);
        if name.is_empty() && !field.has_focus() {
            field.request_focus();
        }
        egui::ScrollArea::vertical()
            .max_height(200.0)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(sql)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(6),
                );
            });
        ui.horizontal(|ui| {
            let ok = !name.trim().is_empty() && !sql.trim().is_empty();
            if ui
                .add_enabled(ok, egui::Button::new("Save snippet"))
                .clicked()
                || (ok && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                decision = Some(true);
            }
            if ui.button("Cancel").clicked() {
                decision = Some(false);
            }
        });
    });
    if resp.should_close() {
        decision = Some(false);
    }
    match decision {
        Some(true) => {
            let (n, s) = (name.trim().to_string(), sql.clone());
            app.snippets.add(n.clone(), s);
            app.dialog = Dialog::None;
            app.notify(format!("Saved snippet “{n}”."), false);
        }
        Some(false) => app.dialog = Dialog::None,
        None => {}
    }
}

// ----------------------------------------------------------------- import --

pub struct ImportForm {
    conn: Uuid,
    engine: sqail_client::proto::Engine,
    schema: String,
    table: String,
    path: std::path::PathBuf,
    preview: crate::transfer::CsvPreview,
    /// The file can't be read with the chosen delimiter or encoding.
    preview_error: Option<String>,
    has_header: bool,
    empty_is_null: bool,
    columns: Option<Result<Vec<sqail_client::proto::ColumnInfo>, String>>,
    mapping: Vec<Option<usize>>,
    pub busy: bool,
    /// Set by Cancel: the running import stops and rolls back.
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub progress: u64,
    pub result: Option<Result<u64, String>>,
}

impl ImportForm {
    pub fn new(
        conn: Uuid,
        engine: sqail_client::proto::Engine,
        schema: String,
        table: String,
        path: std::path::PathBuf,
        preview: crate::transfer::CsvPreview,
    ) -> Self {
        Self {
            conn,
            engine,
            schema,
            table,
            path,
            preview,
            preview_error: None,
            has_header: true,
            empty_is_null: true,
            columns: None,
            mapping: Vec::new(),
            busy: false,
            cancel: Default::default(),
            progress: 0,
            result: None,
        }
    }

    pub fn set_columns(&mut self, r: Result<Vec<sqail_client::proto::ColumnInfo>, String>) {
        if let Ok(cols) = &r {
            self.mapping = crate::transfer::auto_map(&self.preview.headers, cols);
        }
        self.columns = Some(r);
    }
}

fn import(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::Import(form) = &mut app.dialog else {
        return;
    };
    let mut close = false;
    let mut start = false;
    let mut reheader = false;
    let resp = Modal::new(Id::unique("import")).show(ctx, |ui| {
        ui.set_width(640.0);
        ui.heading(format!("Import CSV into {}.{}", form.schema, form.table));
        ui.label(
            RichText::new(form.path.display().to_string())
                .monospace()
                .weak(),
        );
        ui.add_enabled_ui(!form.busy, |ui| {
            ui.horizontal(|ui| {
                reheader |= ui
                    .checkbox(&mut form.has_header, "First row is a header")
                    .changed();
                ui.checkbox(&mut form.empty_is_null, "Empty fields are NULL");
            });
            ui.horizontal(|ui| {
                let label = ui.label("Delimiter");
                egui::ComboBox::from_id_salt("import_delimiter")
                    .selected_text(crate::transfer::delimiter_label(form.preview.delimiter))
                    .show_ui(ui, |ui| {
                        for d in crate::transfer::DELIMITERS {
                            reheader |= ui
                                .selectable_value(
                                    &mut form.preview.delimiter,
                                    d,
                                    crate::transfer::delimiter_label(d),
                                )
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(label.id);
                let label = ui.label("Encoding");
                egui::ComboBox::from_id_salt("import_encoding")
                    .selected_text(form.preview.encoding.label())
                    .show_ui(ui, |ui| {
                        for e in crate::transfer::Encoding::ALL {
                            reheader |= ui
                                .selectable_value(&mut form.preview.encoding, e, e.label())
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(label.id);
            });
        });
        if let Some(e) = &form.preview_error {
            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e);
        }
        ui.separator();
        match &form.columns {
            None => {
                ui.spinner();
            }
            Some(Err(e)) => {
                ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e);
            }
            Some(Ok(cols)) => {
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        egui::Grid::new("import_map")
                            .num_columns(4)
                            .striped(true)
                            .show(ui, |ui| {
                                ui.strong("Column");
                                ui.strong("Type");
                                ui.strong("From CSV");
                                ui.strong("First value");
                                ui.end_row();
                                for (i, c) in cols.iter().enumerate() {
                                    ui.label(&c.name);
                                    ui.label(RichText::new(&c.data_type).weak());
                                    let current = form.mapping[i]
                                        .and_then(|m| form.preview.headers.get(m))
                                        .cloned()
                                        .unwrap_or_else(|| "(skip)".into());
                                    egui::ComboBox::from_id_salt(("map", i))
                                        .selected_text(current)
                                        .width(180.0)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut form.mapping[i],
                                                None,
                                                "(skip)",
                                            );
                                            for (h_i, h) in form.preview.headers.iter().enumerate()
                                            {
                                                ui.selectable_value(
                                                    &mut form.mapping[i],
                                                    Some(h_i),
                                                    h,
                                                );
                                            }
                                        });
                                    let sample = form.mapping[i]
                                        .and_then(|m| {
                                            form.preview.rows.first().and_then(|r| r.get(m))
                                        })
                                        .cloned()
                                        .unwrap_or_default();
                                    ui.label(RichText::new(sample).monospace());
                                    ui.end_row();
                                }
                            });
                    });
            }
        }
        ui.separator();
        if form.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                if form.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    ui.label("Cancelling, rolling back…");
                } else {
                    ui.label(format!("Imported {} rows…", form.progress));
                }
            });
        }
        match &form.result {
            Some(Ok(n)) => {
                ui.colored_label(
                    Color32::from_rgb(0x3c, 0xb3, 0x71),
                    format!("Imported {n} rows."),
                );
            }
            Some(Err(e)) => {
                ui.colored_label(
                    Color32::from_rgb(0xd6, 0x45, 0x45),
                    format!("Nothing imported (rolled back): {e}"),
                );
            }
            None => {}
        }
        ui.horizontal(|ui| {
            let ready = !form.busy
                && form.preview_error.is_none()
                && form.result.as_ref().is_none_or(|r| r.is_err())
                && matches!(form.columns, Some(Ok(_)))
                && form.mapping.iter().any(Option::is_some);
            if ui
                .add_enabled(ready, egui::Button::new(RichText::new("Import").strong()))
                .clicked()
            {
                start = true;
            }
            if form.busy {
                let cancelling = form.cancel.load(std::sync::atomic::Ordering::Relaxed);
                if ui
                    .add_enabled(!cancelling, egui::Button::new("Cancel"))
                    .on_hover_text("Stop the import; nothing is imported")
                    .clicked()
                {
                    form.cancel
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
            } else if ui.button("Close").clicked() {
                close = true;
            }
        });
    });
    if resp.should_close() && !form.busy {
        close = true;
    }
    if reheader {
        let (delimiter, encoding) = (form.preview.delimiter, form.preview.encoding);
        match crate::transfer::preview_csv(
            &form.path,
            form.has_header,
            Some(delimiter),
            Some(encoding),
        ) {
            Ok(p) => {
                form.preview = p;
                form.preview_error = None;
                if let Some(Ok(cols)) = &form.columns {
                    form.mapping = crate::transfer::auto_map(&form.preview.headers, cols);
                }
            }
            Err(e) => form.preview_error = Some(format!("{e:#}")),
        }
    }
    if start
        && let (Some(client), Some(Ok(cols))) = (app.service.client.clone(), form.columns.as_ref())
    {
        form.busy = true;
        form.progress = 0;
        form.result = None;
        let spec = crate::transfer::ImportSpec {
            connection: form.conn,
            engine: form.engine,
            schema: Some(form.schema.clone()),
            table: form.table.clone(),
            columns: cols.clone(),
            mapping: form.mapping.clone(),
            has_header: form.has_header,
            delimiter: form.preview.delimiter,
            encoding: form.preview.encoding,
            empty_is_null: form.empty_is_null,
        };
        let path = form.path.clone();
        form.cancel = Default::default();
        let cancel = form.cancel.clone();
        app.worker.spawn(move |sink| async move {
            let res = crate::transfer::import_csv(&client, &path, &spec, &cancel, |n| {
                sink.send(Msg::ImportProgress(n))
            })
            .await;
            sink.send(Msg::ImportDone(res.map_err(|e| format!("{e:#}"))));
        });
    }
    if close {
        app.dialog = Dialog::None;
    }
}

// ------------------------------------------------------------ apply edits --

pub struct ApplyEdits {
    pub tab: u64,
    /// The tab's session: the edits run where the result came from.
    pub session: Uuid,
    pub tx: crate::editing::EditTx,
    pub engine: sqail_client::proto::Engine,
    pub statements: Vec<(String, Vec<sqail_client::proto::Param>)>,
    pub previews: Vec<String>,
    pub busy: bool,
    pub error: Option<String>,
}

fn apply_edits(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::ApplyEdits(d) = &mut app.dialog else {
        return;
    };
    let mut apply = false;
    let mut close = false;
    let resp = Modal::new(Id::unique("apply_edits")).show(ctx, |ui| {
        ui.set_width(700.0);
        ui.heading(format!("Apply {} change(s)", d.statements.len()));
        ui.label(
            RichText::new(match d.tx {
                crate::editing::EditTx::Commit => {
                    "These statements run in one transaction; if any fails, nothing is changed."
                }
                _ => {
                    "These statements become part of the tab's transaction and are not \
                     committed until you click Commit. If any fails, none of them is applied."
                }
            })
            .weak(),
        );
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                let mut text = d
                    .previews
                    .iter()
                    .map(|p| format!("{p};"))
                    .collect::<Vec<_>>()
                    .join("\n");
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .interactive(true),
                );
            });
        if let Some(e) = &d.error {
            ui.colored_label(
                Color32::from_rgb(0xd6, 0x45, 0x45),
                format!("Rolled back: {e}"),
            );
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!d.busy, egui::Button::new(RichText::new("Apply").strong()))
                .clicked()
            {
                apply = true;
            }
            if d.busy {
                ui.spinner();
            }
            if ui
                .add_enabled(!d.busy, egui::Button::new("Cancel"))
                .clicked()
            {
                close = true;
            }
        });
    });
    if resp.should_close() && !d.busy {
        close = true;
    }
    if apply && let Some(client) = app.service.client.clone() {
        d.busy = true;
        d.error = None;
        let (tab, session, tx, engine, stmts) =
            (d.tab, d.session, d.tx, d.engine, d.statements.clone());
        app.worker.run(async move {
            let result = crate::editing::apply(&client, session, engine, stmts, tx)
                .await
                .map_err(|e| format!("{e:#}"));
            Msg::EditsApplied { tab, result }
        });
    }
    if close {
        app.dialog = Dialog::None;
    }
}

// ------------------------------------------------------------- drop table --

/// What a [`DropTable`] dialog drops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropKind {
    Table,
    ForeignTable,
    View,
    MaterializedView,
    /// PostgreSQL `arguments` pick one overload.
    Function {
        arguments: Option<String>,
    },
    Procedure {
        arguments: Option<String>,
    },
}

impl DropKind {
    pub fn noun(&self) -> &'static str {
        match self {
            DropKind::Table => "table",
            DropKind::ForeignTable => "foreign table",
            DropKind::View => "view",
            DropKind::MaterializedView => "materialized view",
            DropKind::Function { .. } => "function",
            DropKind::Procedure { .. } => "procedure",
        }
    }

    pub fn is_routine(&self) -> bool {
        matches!(self, DropKind::Function { .. } | DropKind::Procedure { .. })
    }
}

/// Confirm dropping a table, view or routine.
pub struct DropTable {
    pub connection: Uuid,
    pub engine: sqail_client::proto::Engine,
    pub schema: String,
    /// The table's (view's, routine's) name.
    pub table: String,
    pub kind: DropKind,
    /// Postgres: also drop views and foreign keys that depend on the table.
    pub cascade: bool,
    pub busy: bool,
    pub error: Option<String>,
}

impl DropTable {
    pub fn new(
        connection: Uuid,
        engine: sqail_client::proto::Engine,
        schema: String,
        table: String,
    ) -> Self {
        Self::object(connection, engine, schema, table, DropKind::Table)
    }

    pub fn object(
        connection: Uuid,
        engine: sqail_client::proto::Engine,
        schema: String,
        name: String,
        kind: DropKind,
    ) -> Self {
        Self {
            connection,
            engine,
            schema,
            table: name,
            kind,
            cascade: false,
            busy: false,
            error: None,
        }
    }

    pub fn sql(&self) -> String {
        use sqail_client::proto::Engine;
        let pg = self.engine == Engine::Postgres;
        let keyword = match &self.kind {
            DropKind::Table => {
                return crate::designer::model::drop_table(
                    self.engine,
                    &self.schema,
                    &self.table,
                    self.cascade,
                );
            }
            DropKind::ForeignTable => "FOREIGN TABLE",
            DropKind::View => "VIEW",
            DropKind::MaterializedView => "MATERIALIZED VIEW",
            DropKind::Function { .. } => "FUNCTION",
            DropKind::Procedure { .. } => "PROCEDURE",
        };
        let mut sql = format!(
            "DROP {keyword} {}",
            crate::sql::qualified_name(self.engine, Some(&self.schema), &self.table)
        );
        if let DropKind::Function { arguments: Some(a) }
        | DropKind::Procedure { arguments: Some(a) } = &self.kind
            && pg
        {
            sql.push_str(&format!("({a})"));
        }
        if self.cascade && pg {
            sql.push_str(" CASCADE");
        }
        sql
    }
}

fn drop_table(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::DropTable(d) = &mut app.dialog else {
        return;
    };
    let mut run = false;
    let mut close = false;
    let resp = Modal::new(Id::unique("drop_table")).show(ctx, |ui| {
        ui.set_width(480.0);
        ui.heading(format!("Drop {} {}?", d.kind.noun(), d.table));
        if d.kind == DropKind::Table {
            ui.label("The table and all its rows are deleted. This cannot be undone.");
        } else {
            ui.label("This cannot be undone.");
        }
        if d.engine == sqail_client::proto::Engine::Postgres {
            let what = if d.kind == DropKind::Table {
                "Also drop the views and foreign keys that depend on it (CASCADE)"
            } else {
                "Also drop the objects that depend on it (CASCADE)"
            };
            ui.checkbox(&mut d.cascade, what);
        }
        ui.add_space(4.0);
        ui.label(RichText::new(format!("{};", d.sql())).monospace());
        if let Some(e) = &d.error {
            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !d.busy,
                    egui::Button::new(
                        RichText::new("Drop")
                            .strong()
                            .color(Color32::from_rgb(0xd6, 0x45, 0x45)),
                    ),
                )
                .clicked()
            {
                run = true;
            }
            if d.busy {
                ui.spinner();
            }
            if ui
                .add_enabled(!d.busy, egui::Button::new("Cancel"))
                .clicked()
            {
                close = true;
            }
        });
    });
    if resp.should_close() && !d.busy {
        close = true;
    }
    if run && let Some(client) = app.service.client.clone() {
        d.busy = true;
        d.error = None;
        let plan = crate::designer::model::Plan {
            body: vec![d.sql()],
            ..Default::default()
        };
        let (conn, engine, schema, table) =
            (d.connection, d.engine, d.schema.clone(), d.table.clone());
        app.worker.run(async move {
            let result = crate::designer::apply(&client, conn, engine, plan)
                .await
                .map_err(|e| format!("{e:#}"));
            Msg::TableDropped {
                conn,
                schema,
                table,
                result,
            }
        });
    }
    if close {
        app.dialog = Dialog::None;
    }
}

fn confirm_close_transaction(
    ctx: &egui::Context,
    app: &mut SqailApp,
    target: Option<u64>,
    switch_to: Option<Option<Uuid>>,
) {
    // Look the tab up by id; if it closed meanwhile there is nothing to ask.
    let target = match target {
        Some(id) => match app.tab_index(id) {
            Some(i) => Some(i),
            None => {
                app.dialog = Dialog::None;
                return;
            }
        },
        None => None,
    };
    let mut decision = None;
    let resp = Modal::new(Id::unique("confirm_close_tx")).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.heading("Uncommitted transaction");
        let what = match target {
            Some(i) => format!(
                "“{}” has an open transaction.",
                app.tabs.get(i).map_or("", |t| t.title.as_str())
            ),
            None => "Some tabs have open transactions.".to_string(),
        };
        ui.label(what);
        let (doing, label) = match (target, switch_to) {
            (Some(_), Some(_)) => ("Switching the connection", "Roll back and switch"),
            (Some(_), None) => ("Closing", "Roll back and close"),
            (None, _) => ("Closing", "Roll back and quit"),
        };
        ui.label(
            RichText::new(format!(
                "{doing} rolls the changes back. Commit first to keep them."
            ))
            .weak(),
        );
        ui.horizontal(|ui| {
            if ui
                .button(RichText::new(label).color(Color32::from_rgb(0xd6, 0x45, 0x45)))
                .clicked()
            {
                decision = Some(true);
            }
            if ui.button("Cancel").clicked() {
                decision = Some(false);
            }
        });
    });
    if resp.should_close() {
        decision = Some(false);
    }
    match decision {
        Some(true) => {
            app.dialog = Dialog::None;
            match target {
                Some(i) => {
                    if let Some(t) = app.tabs.get_mut(i) {
                        t.in_transaction = false;
                    }
                    match switch_to {
                        Some(conn) => app.set_connection(i, conn),
                        None => app.request_close_tab(i),
                    }
                }
                None => {
                    app.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        Some(false) => app.dialog = Dialog::None,
        None => {}
    }
}

pub fn show(ctx: &egui::Context, app: &mut SqailApp) {
    match app.dialog {
        Dialog::None => {}
        Dialog::Welcome(_) => welcome(ctx, app),
        Dialog::Connection(_) => connection_form(ctx, app),
        Dialog::AzureDiscover(_) => azure_discover(ctx, app),
        Dialog::Settings(_) => crate::settings_ui::show(ctx, app),
        Dialog::ConfirmDelete(..) => confirm_delete(ctx, app),
        Dialog::ConfirmClose(_) => confirm_close(ctx, app),
        Dialog::SaveSnippet { .. } => save_snippet(ctx, app),
        Dialog::Import(_) => import(ctx, app),
        Dialog::ApplyEdits(_) => apply_edits(ctx, app),
        Dialog::DropTable(_) => drop_table(ctx, app),
        Dialog::ConfirmCloseTransaction(target) => {
            confirm_close_transaction(ctx, app, target, None)
        }
        Dialog::ConfirmSwitchTransaction(idx, conn) => {
            confirm_close_transaction(ctx, app, Some(idx), Some(conn))
        }
        Dialog::ConfirmRun(_) => confirm_run(ctx, app),
        Dialog::ConfirmClearHistory => confirm_clear_history(ctx, app),
    }
}

fn confirm_clear_history(ctx: &egui::Context, app: &mut SqailApp) {
    let mut decision = None;
    let n = app.history.entries.len();
    let resp = Modal::new(Id::unique("confirm_clear_history")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.heading("Clear the query history");
        ui.label(format!(
            "Delete all {n} queries from the history? This can't be undone."
        ));
        ui.horizontal(|ui| {
            if ui
                .button(RichText::new("Clear history").color(Color32::from_rgb(0xd6, 0x45, 0x45)))
                .clicked()
            {
                decision = Some(true);
            }
            if ui.button("Cancel").clicked() {
                decision = Some(false);
            }
        });
    });
    if resp.should_close() {
        decision = Some(false);
    }
    match decision {
        Some(true) => {
            app.history.clear();
            app.dialog = Dialog::None;
        }
        Some(false) => app.dialog = Dialog::None,
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use sqail_client::proto::Engine;

    use super::*;

    fn connection(params: ConnectionParams) -> Connection {
        Connection {
            id: Uuid::new_v4(),
            name: "azure".into(),
            engine: params.engine(),
            params,
            has_password: true,
            has_ssl_client_key: false,
            read_only: true,
            confirm_writes: true,
            color: Some("#c0392b".into()),
            environment: Some("prod".into()),
            folder: None,
            created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
            updated_at: "2026-01-01T00:00:00Z".parse().unwrap(),
        }
    }

    fn entra_source() -> Connection {
        connection(ConnectionParams::Mssql(MssqlParams {
            host: "first.database.windows.net".into(),
            port: 1433,
            instance: None,
            database: Some("first".into()),
            auth: MssqlAuth::EntraServicePrincipal {
                tenant: "t".into(),
                client_id: "app".into(),
            },
            encrypt: MssqlEncrypt::Required,
            trust_server_certificate: false,
        }))
    }

    fn db(kind: AzureServerKind, host: &str, database: &str) -> AzureDatabase {
        AzureDatabase {
            kind,
            subscription_id: "s1".into(),
            resource_group: "rg".into(),
            server: host.split('.').next().unwrap().into(),
            host: host.into(),
            port: if kind == AzureServerKind::PostgresFlexible {
                5432
            } else {
                1433
            },
            database: database.into(),
            location: "westeurope".into(),
            admin_login: Some("dbadmin".into()),
        }
    }

    #[test]
    fn copy_names_count_up() {
        assert_eq!(copy_name("prod", &["prod"]), "prod (copy)");
        assert_eq!(
            copy_name("prod", &["prod", "prod (copy)", "prod (copy 2)"]),
            "prod (copy 3)"
        );
    }

    #[test]
    fn duplicates_keep_the_secrets_of_the_original() {
        let src = entra_source();
        let f = ConnForm::duplicate(&src, &["azure"]);
        assert_eq!(f.secret_source(), Some(src.id));
        assert!(f.editing.is_none());
        let input = f.input().unwrap();
        assert_eq!(input.name, "azure (copy)");
        assert_eq!(input.password, None, "the stored secret is copied");
        assert_eq!(input.params, src.params);
    }

    #[test]
    fn discovered_sql_signs_in_like_the_source_and_postgres_as_admin() {
        let src = entra_source();
        let sql = db(
            AzureServerKind::SqlServer,
            "other.database.windows.net",
            "sales",
        );
        let (input, from) = discovered_input(&sql, &src, Some("Azure".into()));
        assert_eq!(input.name, "other/sales");
        assert_eq!(from, Some(src.id));
        assert_eq!(input.confirm_writes, Some(true));
        assert!(input.read_only && input.folder.as_deref() == Some("Azure"));
        let ConnectionParams::Mssql(p) = &input.params else {
            panic!("{:?}", input.params)
        };
        assert_eq!(p.database.as_deref(), Some("sales"));
        assert!(matches!(p.auth, MssqlAuth::EntraServicePrincipal { .. }));

        let pg = db(
            AzureServerKind::PostgresFlexible,
            "pg.postgres.database.azure.com",
            "app",
        );
        let (input, from) = discovered_input(&pg, &src, None);
        assert_eq!(from, None, "an Entra secret is no PostgreSQL password");
        assert_eq!(input.params.engine(), Engine::Postgres);
        let ConnectionParams::Postgres(p) = &input.params else {
            unreachable!()
        };
        assert_eq!(
            (p.user.as_str(), p.ssl_mode),
            ("dbadmin", PgSslMode::Require)
        );
    }

    #[test]
    fn discovered_databases_that_exist_are_not_picked() {
        let src = entra_source();
        let mut form = DiscoverForm::new(&src);
        let found = AzureDiscovery {
            subscriptions: vec![],
            databases: vec![
                db(
                    AzureServerKind::SqlServer,
                    "FIRST.database.windows.net",
                    "first",
                ),
                db(
                    AzureServerKind::SqlServer,
                    "first.database.windows.net",
                    "second",
                ),
            ],
            warnings: vec![],
        };
        form.on_discovered(Ok(found), &[src]);
        assert_eq!(form.picked, [false, true]);
    }
}
