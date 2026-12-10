//! Servicio nativo de Windows.
//!
//! `servicio instalar` lo registra con arranque automático, dependiente del
//! cliente de red de Windows (para las rutas UNC) y con reinicio si falla.
//! El administrador de servicios lo arranca con `servicio ejecutar`, que
//! informa del estado y atiende la orden de parada con un cierre ordenado.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
    ServiceDependency, ServiceErrorControl, ServiceExitCode, ServiceFailureActions,
    ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus,
    ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use crate::{arrancar, bitacora, Res};

/// Qué ejecutar cuando el administrador de servicios llame.
struct Arranque {
    nombre: String,
    config: PathBuf,
}

static ARRANQUE: OnceLock<Arranque> = OnceLock::new();

fn con_pista(e: windows_service::Error) -> String {
    format!("{e} (¿consola abierta como administrador?)")
}

pub fn instalar(nombre: &str, config: &Path) -> Res<()> {
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .map_err(con_pista)?;
    let info = ServiceInfo {
        name: OsString::from(nombre),
        display_name: OsString::from(if nombre == "Madriguera" {
            "Madriguera".to_string()
        } else {
            format!("Madriguera ({nombre})")
        }),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: std::env::current_exe()?,
        launch_arguments: vec![
            OsString::from("-c"),
            config.as_os_str().to_owned(),
            OsString::from("servicio"),
            OsString::from("ejecutar"),
            OsString::from("--nombre"),
            OsString::from(nombre),
        ],
        // Cliente SMB: sin él no hay rutas \\servidor\recurso.
        dependencies: vec![ServiceDependency::Service(OsString::from(
            "LanmanWorkstation",
        ))],
        account_name: None,
        account_password: None,
    };
    let servicio = manager
        .create_service(&info, ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)
        .map_err(con_pista)?;
    servicio.set_description(
        "Servidor HTTP/JSON de solo lectura para tablas Visual FoxPro (madriguera-servidor)",
    )?;
    // Si no arranca (la carpeta compartida aún no está disponible) o se
    // cae, se reintenta a los 10 s, 30 s y 60 s.
    servicio.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
        reboot_msg: None,
        command: None,
        actions: Some(
            [10, 30, 60]
                .into_iter()
                .map(|s| ServiceAction {
                    action_type: ServiceActionType::Restart,
                    delay: Duration::from_secs(s),
                })
                .collect(),
        ),
    })?;
    servicio.set_failure_actions_on_non_crash_failures(true)?;
    Ok(())
}

pub fn desinstalar(nombre: &str) -> Res<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(con_pista)?;
    let servicio = manager
        .open_service(
            nombre,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
        )
        .map_err(con_pista)?;
    // Queda marcado para borrar; desaparece al detenerse.
    servicio.delete().map_err(con_pista)?;
    if servicio.query_status()?.current_state != ServiceState::Stopped {
        servicio.stop()?;
    }
    Ok(())
}

/// Entrega el proceso al administrador de servicios hasta que se detenga.
pub fn ejecutar(nombre: &str, config: &Path) -> Res<()> {
    let _ = ARRANQUE.set(Arranque {
        nombre: nombre.to_string(),
        config: config.to_path_buf(),
    });
    service_dispatcher::start(nombre, ffi_principal).map_err(|e| {
        format!(
            "{e}: `servicio ejecutar` lo usa Windows al arrancar el servicio; \
             en una consola usar `servir`"
        )
    })?;
    Ok(())
}

define_windows_service!(ffi_principal, principal);

fn principal(_argumentos: Vec<OsString>) {
    let Some(a) = ARRANQUE.get() else {
        return;
    };
    if let Err(e) = correr(a) {
        bitacora::escribir(format_args!("el servicio terminó con error: {e}"));
    }
}

fn estado(actual: ServiceState, codigo: u32) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: actual,
        controls_accepted: if actual == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code: ServiceExitCode::Win32(codigo),
        checkpoint: 0,
        wait_hint: if actual == ServiceState::StopPending {
            Duration::from_secs(15)
        } else {
            Duration::default()
        },
        process_id: None,
    }
}

fn correr(a: &Arranque) -> Res<()> {
    let handle = axum_server::Handle::new();
    let parar = handle.clone();
    let control = service_control_handler::register(&a.nombre, move |orden| match orden {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            parar.graceful_shutdown(Some(Duration::from_secs(10)));
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    control.set_service_status(estado(ServiceState::Running, 0))?;
    let resultado = arrancar(Some(&a.config), handle, true);
    // Un código distinto de 0 hace que Windows aplique el reinicio.
    let codigo = if resultado.is_ok() { 0 } else { 1 };
    control.set_service_status(estado(ServiceState::Stopped, codigo))?;
    resultado
}
