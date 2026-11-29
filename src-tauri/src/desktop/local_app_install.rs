use super::*;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConnectorAppInstallDocument {
    pub(super) install: ConnectorInstallResult,
    pub(super) start: Option<ConnectorStartResult>,
    pub(super) setup: Option<Value>,
    pub(super) config: ConfigDocument,
}

#[tauri::command]
pub(super) async fn check_connector_app_update(
    state: tauri::State<'_, DesktopState>,
    app_id: String,
) -> Result<ConnectorAppUpdateStatus, String> {
    let app_id = app_id.trim();
    if app_id.is_empty() {
        return Err("应用 ID 不能为空".to_string());
    }
    let installed = show_connector(app_id).map_err(|err| err.to_string())?;
    if installed.review_status != "PUBLISHED" {
        return Err("该应用版本未在公开市场发布，请使用原注册来源同步".to_string());
    }
    let selected = installed
        .install_source
        .as_ref()
        .ok_or("该安装记录缺少可验证的来源身份，不能自动匹配公开市场")?;
    let consumer = market_consumer::market_consumer(&state.config_path).await?;
    let update = consumer
        .connector_update(selected, &installed.manifest.version)
        .await?;
    Ok(ConnectorAppUpdateStatus {
        app_id: installed.installation_id(),
        name: installed.manifest.name,
        current_version: installed.manifest.version,
        latest_version: update.version,
        update_available: update.available,
        source: update.source,
    })
}

#[tauri::command]
pub(super) fn start_connector_app_install(
    state: tauri::State<'_, DesktopState>,
    request: StartConnectorAppInstallRequest,
    on_event: tauri::ipc::Channel<LocalAppInstallTask>,
) -> Result<LocalAppInstallTask, String> {
    let StartConnectorAppInstallRequest {
        operation,
        replace,
        app_id,
        name,
        version,
        accept_unreviewed,
        install_source,
        source_identity_migration,
    } = request;
    let identity = RegisteredAppVersionIdentity::parse(app_id, version)?;
    let display_name = name
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| identity.app_id.clone());
    let task = state.local_app_install_tasks.create(
        operation,
        Some(identity.app_id.clone()),
        display_name,
        Some(identity.version.to_string()),
    )?;
    let manager = state.local_app_install_tasks.clone();
    let reporter = LocalAppInstallProgressReporter {
        manager,
        task_id: task.task_id.clone(),
        on_event: Some(on_event),
    };
    reporter.send(task.clone());
    let config_path = state.config_path.clone();
    let runtime = state.runtime.clone();
    let connector_lifecycles = state.connector_lifecycles.clone();
    let connector_processes = state.connector_processes.clone();
    let registered_services = state.registered_services.clone();
    let local_apps = state.local_apps.clone();
    tauri::async_runtime::spawn(async move {
        let result = install_connector_app_with_context(
            &config_path,
            &runtime,
            &connector_lifecycles,
            &connector_processes,
            &registered_services,
            ConnectorInstallOptions {
                operation,
                install_source,
                source_identity_migration,
                identity,
                replace,
                start: true,
                accept_unreviewed,
                progress: Some(reporter.clone()),
            },
        )
        .await;
        match result {
            Ok(document) => {
                reporter.update(|task| {
                    task.app_id = Some(document.install.app_id.clone());
                    task.name = document.install.name.clone();
                    task.version = Some(document.install.version.clone());
                    task.phase = LocalAppInstallTaskPhase::Succeeded;
                    task.progress_percent = Some(100);
                    task.downloaded_bytes = None;
                    task.total_bytes = None;
                    task.message = task.operation.succeeded_message().to_string();
                    task.error = None;
                });
                local_apps.notify(
                    match operation {
                        LocalAppInstallTaskOperation::Install => LocalAppsChangeOperation::Install,
                        LocalAppInstallTaskOperation::Upgrade => LocalAppsChangeOperation::Upgrade,
                        LocalAppInstallTaskOperation::Sync => LocalAppsChangeOperation::Sync,
                    },
                    &document.install.app_id,
                );
            }
            Err(error) => {
                reporter.update(|task| {
                    task.phase = LocalAppInstallTaskPhase::Failed;
                    task.progress_percent = None;
                    task.downloaded_bytes = None;
                    task.total_bytes = None;
                    task.message = task.operation.failed_message().to_string();
                    task.error = Some(error);
                });
            }
        }
    });
    Ok(task)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StartConnectorAppInstallRequest {
    pub(super) install_source: Option<local_app_contract::InstallSource>,
    pub(super) source_identity_migration: bool,
    pub(super) operation: LocalAppInstallTaskOperation,
    pub(super) replace: bool,
    pub(super) app_id: String,
    pub(super) name: Option<String>,
    pub(super) version: String,
    pub(super) accept_unreviewed: bool,
}

#[tauri::command]
pub(super) fn list_connector_app_install_tasks(
    state: tauri::State<'_, DesktopState>,
) -> Vec<LocalAppInstallTask> {
    state.local_app_install_tasks.list()
}

struct PreparedConnectorInstall {
    options: ConnectorInstallOptions,
    resolved_source: ResolvedConnectorSource,
    installation_id: String,
    existing: Option<ConnectorSummary>,
    restart_after_replace: bool,
    bundled_cli: Option<PathBuf>,
    provenance: ConnectorInstallProvenance,
    operation_kind: ConnectorOperationKind,
}

struct ConnectorInstallExecution<'a> {
    config_path: &'a Path,
    runtime_manager: &'a AgentRuntimeManager,
    connector_lifecycles: &'a ConnectorLifecycleManager,
    connector_processes: &'a ConnectorProcessManager,
    registered_services: &'a RegisteredServiceMonitor,
}

pub(super) async fn install_connector_app_with_context(
    config_path: &Path,
    runtime_manager: &AgentRuntimeManager,
    connector_lifecycles: &ConnectorLifecycleManager,
    connector_processes: &ConnectorProcessManager,
    registered_services: &RegisteredServiceMonitor,
    options: ConnectorInstallOptions,
) -> Result<ConnectorAppInstallDocument, String> {
    let request = ConnectorInstallLogRequest::from_options(&options);
    let execution = ConnectorInstallExecution {
        config_path,
        runtime_manager,
        connector_lifecycles,
        connector_processes,
        registered_services,
    };
    match run_connector_install(&execution, options).await {
        Ok(document) => Ok(document),
        Err(failure) => {
            log_connector_install_failure(runtime_manager, &request, &failure).await;
            Err(failure.error)
        }
    }
}

async fn run_connector_install(
    execution: &ConnectorInstallExecution<'_>,
    options: ConnectorInstallOptions,
) -> Result<ConnectorAppInstallDocument, ConnectorInstallFailure> {
    let prepared = prepare_connector_install(
        execution.config_path,
        execution.connector_processes,
        options,
    )
    .await?;
    let operation = execution
        .connector_lifecycles
        .begin(
            &prepared.installation_id,
            prepared.operation_kind,
            Some(prepared.options.identity.version.to_string()),
            if prepared.operation_kind == ConnectorOperationKind::Upgrade {
                "正在切换应用版本"
            } else {
                "正在安装应用"
            },
        )
        .await
        .at_stage(ConnectorInstallStage::BeginLifecycle)?;
    let result = execute_connector_install(execution, &operation, &prepared).await;
    finish_connector_install_lifecycle(execution, operation, &prepared.installation_id, result)
        .await
}

async fn prepare_connector_install(
    config_path: &Path,
    connector_processes: &ConnectorProcessManager,
    options: ConnectorInstallOptions,
) -> Result<PreparedConnectorInstall, ConnectorInstallFailure> {
    if let Some(progress) = options.progress.as_ref() {
        progress.report(
            LocalAppInstallTaskPhase::Resolving,
            Some(5),
            "正在解析平台注册版本",
        );
    }
    ensure_config_exists(config_path).at_stage(ConnectorInstallStage::Resolve)?;
    let (resolved_source, provenance) = resolve_install_package(config_path, &options)
        .await
        .at_stage(ConnectorInstallStage::Resolve)?;
    if let Some(progress) = options.progress.as_ref() {
        progress.report(
            LocalAppInstallTaskPhase::Verifying,
            Some(60),
            "正在校验应用清单与平台身份",
        );
    }
    let candidate_manifest =
        load_connector_manifest(resolved_source.path()).at_stage(ConnectorInstallStage::Verify)?;
    let installation_id = provenance.installation_id(&candidate_manifest.app_id);
    if let Some(progress) = options.progress.as_ref() {
        progress.identity(
            &installation_id,
            &candidate_manifest.name,
            &candidate_manifest.version,
        );
    }
    provenance
        .validate_manifest(&candidate_manifest)
        .at_stage(ConnectorInstallStage::Verify)?;
    let bundled_cli = bundled_baijimu_cli_path();
    managed_tool_dependency::ensure_ready(
        &candidate_manifest,
        bridge_agent::ConnectorManagedToolDependencyPhase::Install,
        bundled_cli.as_deref(),
    )
    .await
    .map_err(|err| format!("应用依赖检查失败: {err:#}"))
    .at_stage(ConnectorInstallStage::Dependencies)?;
    let existing = list_connectors()
        .at_stage(ConnectorInstallStage::Inspect)?
        .into_iter()
        .find(|connector| connector.app_id == installation_id);
    let restart_after_replace = if options.replace {
        match existing.as_ref() {
            Some(connector) => {
                connector_local_app_is_healthy(config_path, &connector.app_id, connector_processes)
                    .await
                    .at_stage(ConnectorInstallStage::Inspect)?
            }
            None => false,
        }
    } else {
        false
    };
    let operation_kind = if existing.is_some() && options.replace {
        ConnectorOperationKind::Upgrade
    } else {
        ConnectorOperationKind::Install
    };
    Ok(PreparedConnectorInstall {
        options,
        resolved_source,
        installation_id,
        existing,
        restart_after_replace,
        bundled_cli,
        provenance,
        operation_kind,
    })
}

async fn execute_connector_install(
    execution: &ConnectorInstallExecution<'_>,
    operation: &ConnectorLifecycleOperation,
    prepared: &PreparedConnectorInstall,
) -> Result<ConnectorAppInstallDocument, ConnectorInstallFailure> {
    report_install_progress(
        prepared.options.progress.as_ref(),
        LocalAppInstallTaskPhase::Installing,
        72,
        "正在安装并注册应用",
    );
    execution
        .connector_lifecycles
        .advance(
            &prepared.installation_id,
            &operation.id,
            prepared.operation_kind.lifecycle(),
            "正在安装并注册应用",
            Some(72),
        )
        .at_stage(ConnectorInstallStage::Install)?;
    let install = install_connector_candidate(
        execution.config_path,
        execution.connector_processes,
        prepared,
    )
    .await
    .at_stage(ConnectorInstallStage::Install)?;
    start_and_refresh_installed_connector(execution, operation, prepared, install).await
}

fn report_install_progress(
    progress: Option<&LocalAppInstallProgressReporter>,
    phase: LocalAppInstallTaskPhase,
    percent: u8,
    message: &str,
) {
    if let Some(progress) = progress {
        progress.report(phase, Some(percent), message);
    }
}

include!("local_app_install/execution.rs");

async fn resolve_install_package(
    config_path: &Path,
    options: &ConnectorInstallOptions,
) -> Result<(ResolvedConnectorSource, ConnectorInstallProvenance), String> {
    Ok(match options.install_source.as_ref() {
        Some(selection @ local_app_contract::InstallSource::Market { .. }) => {
            if options.accept_unreviewed {
                return Err("公开市场安装不能同时声明未审核来源".into());
            }
            market_consumer::resolve_market_install(
                config_path,
                &options.identity,
                selection,
                options.source_identity_migration,
                options.progress.as_ref(),
            )
            .await?
        }
        Some(local_app_contract::InstallSource::Environment { source }) => {
            if !options.accept_unreviewed {
                return Err("来源环境安装需要显式接受环境授权版本".into());
            }
            validate_environment_install_identity(&options.identity, source)?;
            environment_install::resolve(
                config_path,
                environment_install::Selection::Legacy(source),
                options.source_identity_migration,
                options.progress.as_ref(),
            )
            .await?
        }
        None if options.accept_unreviewed && options.identity.app_id.contains('/') => {
            let source = local_app_contract::bundle::LocatedAppVersion {
                resource_locator: options
                    .identity
                    .app_id
                    .parse()
                    .map_err(|error: local_app_contract::ContractError| error.to_string())?,
                version: options
                    .identity
                    .version
                    .to_string()
                    .parse()
                    .map_err(|error: local_app_contract::ContractError| error.to_string())?,
            };
            environment_install::resolve(
                config_path,
                environment_install::Selection::Bundle(&source),
                options.source_identity_migration,
                options.progress.as_ref(),
            )
            .await?
        }
        None => return Err("安装必须显式提供来源环境与应用身份，请重新选择安装来源".into()),
    })
}

pub(super) fn validate_environment_install_identity(
    identity: &RegisteredAppVersionIdentity,
    source: &local_app_contract::SourceVersion,
) -> Result<(), String> {
    if source.application.app_id.as_str() != identity.app_id.as_str()
        || source.version.to_string() != identity.version.to_string()
    {
        return Err("所选来源应用及版本必须与安装请求一致".into());
    }
    Ok(())
}

include!("local_app_install/failure.rs");
