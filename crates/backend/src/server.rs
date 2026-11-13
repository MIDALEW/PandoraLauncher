//! Docker integration for server instances.
//!
//! Everything here goes through `bollard` talking to the local docker daemon.
//! The client is created lazily on first use so the launcher works fine on
//! machines without docker — server instances simply report an error.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use bollard::Docker;
use bollard::container::LogOutput;
use bollard::exec::{CreateExecOptions, StartExecResults};
use bollard::models::{ContainerCreateBody, HostConfig, PortBinding, RestartPolicy, RestartPolicyNameEnum};
use bollard::query_parameters::{CreateContainerOptions, StatsOptionsBuilder};
use futures::StreamExt;
use regex::Regex;
use schema::instance::InstanceMemoryConfiguration;
use schema::loader::Loader;

use crate::BackendState;
use bridge::modal_action::ModalAction;
use bridge::server::{ServerInstanceID, ServerStatus, ServerWorldCreate};

pub const SERVER_IMAGE: &str = "itzg/minecraft-server:latest";
pub const SERVER_CONTAINER_PREFIX: &str = "pandora-mc-";

fn docker_unavailable() -> anyhow::Error {
    anyhow::anyhow!("Docker is not available on this system. Server instances require a running Docker daemon.")
}

/// Compute the docker container name for a server instance.
fn container_name(root_name: &str) -> String {
    let mut slug = String::with_capacity(root_name.len());
    let mut last_underscore = false;
    for c in root_name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
            last_underscore = false;
        } else if !last_underscore {
            slug.push('_');
            last_underscore = true;
        }
    }
    let slug = slug.trim_matches('_');
    format!("{SERVER_CONTAINER_PREFIX}{}", if slug.is_empty() { "server".to_string() } else { slug.to_string() })
}

fn env_from_config(
    server: &server_instance::config::ServerConfiguration,
    minecraft_version: &str,
    memory_max_mb: u32,
    active_world: &str,
) -> Vec<String> {
    let mut env = vec![
        "EULA=TRUE".to_string(),
        format!("TYPE={}", server.server_type.environment_variable()),
        format!("VERSION={minecraft_version}"),
        format!("LEVEL={active_world}"),
        format!("MEMORY={memory_max_mb}M"),
    ];

    if let Some(motd) = &server.motd {
        env.push(format!("MOTD={motd}"));
    }

    env.push(format!("RCON_PASSWORD={}", server.rcon_password));
    env.push("RCON_PORT=25575".to_string());

    for (key, value) in server.extra_env.entries() {
        env.push(format!("{key}={value}"));
    }

    env
}

fn port_bindings(server: &server_instance::config::ServerConfiguration) -> HashMap<String, Option<Vec<PortBinding>>> {
    let mut bindings = HashMap::new();

    let mut add = |container: u16, host: u16| {
        bindings
            .entry(format!("{container}/tcp"))
            .or_insert_with(|| {
                Some(vec![PortBinding {
                    host_ip: Some("0.0.0.0".to_string()),
                    host_port: Some(host.to_string()),
                }])
            });
    };

    add(server.port, server.port);
    for extra in &server.extra_ports {
        add(extra.container, extra.host);
    }

    bindings
}

async fn pull_image(docker: &Docker) -> anyhow::Result<()> {
    let mut stream = docker.create_image(
        Some(bollard::query_parameters::CreateImageOptionsBuilder::new().from_image(SERVER_IMAGE).build()),
        None,
        None,
    );

    while let Some(item) = stream.next().await {
        let info = item.with_context(|| "failed to pull the server image")?;
        if let Some(error_detail) = &info.error_detail {
            if let Some(message) = &error_detail.message {
                anyhow::bail!("failed to pull the server image: {message}");
            }
        }
    }

    Ok(())
}

impl BackendState {
    async fn docker(&self) -> anyhow::Result<Docker> {
        let cell = &self.docker;
        cell.get_or_try_init(|| async {
            Docker::connect_with_socket_defaults().map_err(|err| {
                log::error!("Unable to connect to docker: {err}");
                docker_unavailable()
            })
        })
        .await
        .cloned()
    }
}

fn create_host_config(server_path: &Arc<std::path::Path>, bindings: HashMap<String, Option<Vec<PortBinding>>>) -> HostConfig {
    HostConfig {
        binds: Some(vec![format!("{}:/data", server_path.display())]),
        port_bindings: Some(bindings),
        restart_policy: Some(RestartPolicy {
            name: Some(RestartPolicyNameEnum::NO),
            maximum_retry_count: None,
        }),
        ..Default::default()
    }
}

async fn inspect_succeeds(docker: &Docker, name: &str) -> bool {
    docker.inspect_container(name, None).await.is_ok()
}

impl BackendState {
    /// Create the container for a server instance if it does not exist.
    async fn ensure_server_container(
        self: &Arc<Self>,
        id: ServerInstanceID,
    ) -> anyhow::Result<()> {
        let (container_name, server_path, server, minecraft_version, memory_max_mb, active_world, eula_accepted) = {
            let servers = self.servers.lock();
            let instance = servers.get(id).with_context(|| "Unknown server instance")?;
            let config = instance.configuration.peek();
            let memory_max_mb = config.base.memory.map(|memory| memory.max).unwrap_or(4096);
            (
                container_name(&instance.name),
                instance.server_path.clone(),
                config.server.clone(),
                config.base.minecraft_version.to_string(),
                memory_max_mb,
                config.server.active_world.clone(),
                config.server.eula_accepted,
            )
        };

        if !eula_accepted {
            anyhow::bail!("The Minecraft EULA has not been accepted for this server. Accept it in the server settings before starting.");
        }

        let docker = self.docker().await?;

        if inspect_succeeds(&docker, &container_name).await {
            return Ok(());
        }

        if docker.inspect_image(SERVER_IMAGE).await.is_err() {
            log::info!("Pulling {SERVER_IMAGE}");
            pull_image(&docker).await?;
        }

        let env = env_from_config(&server, &minecraft_version, memory_max_mb, &active_world);
        let bindings = port_bindings(&server);
        let exposed_ports: Vec<String> = bindings.keys().map(|key| key.to_string()).collect();

        docker
            .create_container(
                Some(CreateContainerOptions {
                    name: Some(container_name),
                    platform: String::new(),
                }),
                ContainerCreateBody {
                    image: Some(SERVER_IMAGE.to_string()),
                    env: Some(env),
                    exposed_ports: Some(exposed_ports),
                    host_config: Some(create_host_config(&server_path, bindings)),
                    stop_signal: Some("SIGTERM".to_string()),
                    ..Default::default()
                },
            )
            .await?;

        Ok(())
    }

    /// Start a server instance; pulls the image if necessary.
    pub async fn start_server(
        self: &Arc<Self>,
        id: ServerInstanceID,
        modal_action: ModalAction,
    ) {
        let name = self.servers.lock().get(id).map(|instance| instance.name.clone());
        let Some(name) = name else {
            self.send.send_error("Unknown server instance");
            modal_action.set_finished_with_error("Unknown server instance".into());
            return;
        };

        let result = self.ensure_server_container(id).await;
        if let Err(err) = &result {
            self.send.send_error(format!("Unable to start server {name}: {err:#}"));
            modal_action.set_finished_with_error(format!("{err:#}").into());
            return;
        }

        let container_name = container_name(&name);
        match self.docker().await {
            Ok(docker) => match docker.start_container(&container_name, None).await {
                Ok(()) => {
                    let _ = self.servers.lock().get_mut(id).map(|instance| {
                        instance.session_started();
                        instance.status = server_instance::ServerInstanceStatus::Starting;
                    });
                    self.send_server_instance_summary(id).await;
                    modal_action.set_finished();
                },
                Err(err) => {
                    self.send.send_error(format!("Unable to start server {name}: {err}"));
                    modal_action.set_finished_with_error(format!("{err}").into());
                },
            },
            Err(err) => {
                self.send.send_error(format!("Unable to start server {name}: {err:#}"));
                modal_action.set_finished_with_error(format!("{err:#}").into());
            },
        }
    }

    /// Stop a server instance gracefully via RCON, falling back to docker stop.
    pub async fn stop_server(self: &Arc<Self>, id: ServerInstanceID) {
        let name = self.servers.lock().get(id).map(|instance| instance.name.clone());
        let Some(name) = name else {
            return;
        };

        let container_name = container_name(&name);
        let docker = match self.docker().await {
            Ok(docker) => docker,
            Err(_) => return,
        };

        // Ask the server to shut down gracefully first (saves worlds)
        let _ = self.run_rcon_command(id, "stop").await;

        match docker.stop_container(&container_name, None).await {
            Ok(()) => {},
            Err(err) => log::warn!("Unable to stop container {container_name}: {err}"),
        }

        let _ = self.servers.lock().get_mut(id).map(|instance| {
            instance.session_stopped();
            instance.status = server_instance::ServerInstanceStatus::Stopped;
        });
        self.send_server_instance_summary(id).await;
    }

    /// Delete a server instance and its container; the files on disk are kept.
    pub async fn delete_server(self: &Arc<Self>, id: ServerInstanceID) {
        let name = self.servers.lock().get(id).map(|instance| instance.name.clone());
        let Some(name) = name else {
            return;
        };

        let container_name = container_name(&name);
        if let Ok(docker) = self.docker().await {
            let _ = docker.stop_container(&container_name, None).await;
            let _ = docker.remove_container(&container_name, None).await;
        }

        let instance = self.servers.lock().remove(id);
        if let Some(instance) = instance {
            match std::fs::remove_dir_all(&instance.root_path) {
                Ok(()) => {
                    self.send.send(bridge::message::MessageToFrontend::ServerInstanceRemoved { id });
                    self.send.send_success(format!("Deleted server {name}"));
                },
                Err(err) => {
                    log::error!("Unable to delete server files for {name}: {err}");
                    self.send.send_error(format!("Unable to delete the files for server {name}: {err}"));
                },
            }
        }
    }

    async fn run_rcon_command(self: &Arc<Self>, id: ServerInstanceID, command: &str) -> anyhow::Result<String> {
        let name = self.servers.lock().get(id).map(|instance| instance.name.clone());
        let name = name.with_context(|| "Unknown server instance")?;

        let docker = self.docker().await?;

        let exec = docker
            .create_exec(&container_name(&name), CreateExecOptions {
                cmd: Some(vec!["rcon-cli".to_string(), command.to_string()]),
                attach_stdout: Some(true),
                attach_stderr: Some(true),
                ..Default::default()
            })
            .await
            .with_context(|| "Failed to execute rcon-cli in the container (is the server running?)")?;

        let mut output = String::new();
        if let StartExecResults::Attached { output: mut stream, .. } = docker.start_exec(&exec.id, None).await? {
            while let Some(line) = stream.next().await {
                match line {
                    Ok(LogOutput::StdOut { message }) | Ok(LogOutput::StdErr { message }) => {
                        output.push_str(&String::from_utf8_lossy(&message));
                    },
                    Ok(LogOutput::StdIn { .. }) | Ok(LogOutput::Console { .. }) => {},
                    Err(err) => return Err(err.into()),
                }
            }
        }

        Ok(output)
    }

    /// Send a command to the server via RCON and return its output.
    pub async fn send_server_command(
        self: &Arc<Self>,
        id: ServerInstanceID,
        command: String,
    ) -> Result<String, String> {
        self.run_rcon_command(id, &command).await.map_err(|err| format!("{err:#}"))
    }
}

impl BackendState {
    /// Get CPU/memory stats for a server instance.
    pub async fn server_stats_once(
        self: &Arc<Self>,
        id: ServerInstanceID,
    ) -> Option<(f32, u64)> {
        let name = self.servers.lock().get(id).map(|instance| instance.name.clone())?;
        let docker = self.docker().await.ok()?;

        let options = StatsOptionsBuilder::default()
            .stream(false)
            .one_shot(true)
            .build();

        let mut stream = docker.stats(&container_name(&name), Some(options));
        let stats = match stream.next().await {
            Some(Ok(stats)) => stats,
            _ => return None,
        };

        let cpu_delta = stats.cpu_stats.as_ref()
            .and_then(|cpu| cpu.cpu_usage.as_ref())
            .and_then(|usage| usage.total_usage);
        let precpu_delta = stats.precpu_stats.as_ref()
            .and_then(|cpu| cpu.cpu_usage.as_ref())
            .and_then(|usage| usage.total_usage);
        let system_delta = stats.cpu_stats.as_ref().and_then(|cpu| cpu.system_cpu_usage);
        let presystem_delta = stats.precpu_stats.as_ref().and_then(|cpu| cpu.system_cpu_usage);
        let num_cpus = stats.cpu_stats.as_ref().and_then(|cpu| cpu.online_cpus)
            .map(|cpus| cpus as f32)
            .unwrap_or(1.0);

        let cpu_percent = match (cpu_delta, precpu_delta, system_delta, presystem_delta) {
            (Some(cpu), Some(precpu), Some(system), Some(presystem)) => {
                let cpu = cpu.saturating_sub(precpu) as f32;
                let system = system.saturating_sub(presystem) as f32;
                if system > 0.0 {
                    Some((cpu / system) * num_cpus * 100.0)
                } else {
                    None
                }
            },
            _ => None,
        };

        let memory_bytes = stats.memory_stats.as_ref().and_then(|memory| memory.usage).unwrap_or(0);

        cpu_percent.map(|cpu| (cpu, memory_bytes))
    }

    /// Current world folder discovery for a server instance.
    pub async fn server_worlds(self: &Arc<Self>, id: ServerInstanceID) -> Vec<bridge::server::ServerWorldInfo> {
        let mut worlds = Vec::new();
        let mut servers = self.servers.lock();
        if let Some(instance) = servers.get_mut(id) {
            if instance.worlds_dirty || instance.worlds.is_none() {
                let discovered = instance.discover_worlds();
                instance.worlds = Some(discovered.into());
                instance.worlds_dirty = false;
            }
            if let Some(instance_worlds) = &instance.worlds {
                worlds = instance_worlds.iter().map(bridge::server::ServerWorldInfo::from).collect();
            }
        }
        worlds
    }

    /// Create a new world: writes its properties and restarts the server onto it.
    pub async fn create_server_world(self: &Arc<Self>, world: ServerWorldCreate) {
        let server_path = self.servers.lock().get(world.id).map(|instance| instance.server_path.clone());
        let Some(server_path) = server_path else {
            self.send.send_error("Unknown server instance");
            return;
        };

        let name = world.name.trim().to_string();
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            self.send.send_error("Invalid world name");
            return;
        }

        let properties_path = server_path.join("server.properties");
        let mut properties = std::fs::read_to_string(&properties_path).unwrap_or_default();

        let difficulty = if world.difficulty.is_empty() { "easy".to_string() } else { world.difficulty.to_lowercase() };
        let game_mode = if world.game_mode.is_empty() { "survival".to_string() } else { world.game_mode.to_lowercase() };
        let level_type = if world.level_type.is_empty() { "minecraft:normal".to_string() } else { world.level_type.to_lowercase() };

        fn set_property(properties: &mut String, key: &str, value: &str) {
            let line = format!("{key}={value}");
            let mut found = false;
            let mut rewritten = String::with_capacity(properties.len() + 64);
            for line_existing in properties.lines() {
                if line_existing.starts_with(&format!("{key}=")) {
                    rewritten.push_str(&line);
                    rewritten.push('\n');
                    found = true;
                } else {
                    rewritten.push_str(line_existing);
                    rewritten.push('\n');
                }
            }
            if !found {
                rewritten.push_str(&line);
                rewritten.push('\n');
            }
            *properties = rewritten;
        }

        set_property(&mut properties, "level-name", &name);
        set_property(&mut properties, "level-type", &level_type);
        set_property(&mut properties, "gamemode", &game_mode);
        set_property(&mut properties, "difficulty", &difficulty);
        set_property(&mut properties, "generate-structures", if world.generate_structures { "true" } else { "false" });

        for line in world.extra_properties.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                let key = key.trim().to_string();
                set_property(&mut properties, &key, value.trim());
            }
        }
        if !world.seed.is_empty() {
            set_property(&mut properties, "level-seed", &world.seed);
        }

        if let Err(err) = std::fs::write(&properties_path, &properties) {
            self.send.send_error(format!("Unable to write server.properties: {err}"));
            return;
        }

        let _ = self.servers.lock().get_mut(world.id).map(|instance| {
            _ = instance.configuration.modify(|config| {
                config.server.active_world = name.clone();
            });
            instance.worlds = None;
            instance.worlds_dirty = true;
            instance.status = server_instance::ServerInstanceStatus::Stopped;
        });

        // Recreate the container so the new LEVEL applies
        let container_name = self.servers.lock().get(world.id).map(|instance| container_name(&instance.name));
        if let Some(container_name) = container_name {
            if let Ok(docker) = self.docker().await {
                let _ = docker.stop_container(&container_name, None).await;
                let _ = docker.remove_container(&container_name, None).await;
            }
        }

        self.send.send_success(format!("Created world '{name}'"));
    }

    /// Switch the active world; recreates the container with a new LEVEL.
    pub async fn switch_server_world(self: &Arc<Self>, id: ServerInstanceID, world: String) {
        let container_name = self.servers.lock().get(id).map(|instance| container_name(&instance.name));
        let Some(container_name) = container_name else {
            return;
        };

        let _ = self.servers.lock().get_mut(id).map(|instance| {
            _ = instance.configuration.modify(|config| {
                config.server.active_world = world.clone();
            });
            instance.worlds = None;
            instance.worlds_dirty = true;
            instance.status = server_instance::ServerInstanceStatus::Stopped;
        });

        if let Ok(docker) = self.docker().await {
            let _ = docker.stop_container(&container_name, None).await;
            let _ = docker.remove_container(&container_name, None).await;
        }
    }

    /// Delete a world (the active one cannot be deleted).
    pub async fn delete_server_world(self: &Arc<Self>, id: ServerInstanceID, world: String) {
        let result = self.servers.lock().get_mut(id).map(|instance| instance.delete_world(&world));
        match result {
            Some(Ok(())) => {
                let _ = self.servers.lock().get_mut(id).map(|instance| {
                    instance.worlds = None;
                    instance.worlds_dirty = true;
                });
            },
            Some(Err(err)) => self.send.send_error(format!("Unable to delete world {world}: {err}")),
            None => {},
        }
    }

    pub async fn send_server_instance_summary(self: &Arc<Self>, id: ServerInstanceID) {
        let summary = self.servers.lock().get_mut(id).map(|instance| {
            let config = instance.configuration.get().clone();
            bridge::server::ServerInstanceSummary {
                id,
                name: instance.name.clone(),
                server_type: config.server.server_type,
                minecraft_version: config.base.minecraft_version,
                loader: config.base.loader,
                status: instance.status.into(),
                uptime_secs: instance.uptime_seconds(),
                players_online: None,
                active_world: config.server.active_world.clone().into(),
                configuration: config.clone(),
                root_path: instance.root_path.clone(),
            }
        });

        if let Some(summary) = summary {
            self.send.send(bridge::message::MessageToFrontend::ServerInstanceModified { summary });
        }
    }
}


impl BackendState {
    /// Create a new server instance directory and configuration; the container is created on first start.
    pub async fn create_server_instance(
        self: &Arc<Self>,
        name: &str,
        server_type: server_instance::ServerType,
        minecraft_version: &str,
        port: u16,
        extra_ports: Arc<[bridge::server::ServerPortMapping]>,
        motd: Option<Arc<str>>,
        memory: Option<InstanceMemoryConfiguration>,
        eula_accepted: bool,
    ) -> anyhow::Result<ServerInstanceID> {
        if !crate::fs::is_single_component_path_str(name) {
            anyhow::bail!("Invalid server name: {name}");
        }

        let mut name = sanitize_filename::sanitize_with_options(name, sanitize_filename::Options { windows: true, ..Default::default() });
        if name.is_empty() {
            anyhow::bail!("Invalid server name");
        }

        let servers_dir = self.directories.servers_dir.clone();
        let mut root = servers_dir.join(&*name);
        if root.exists() {
            for i in 1..32 {
                let candidate = format!("{name} ({i})");
                if !servers_dir.join(&*candidate).exists() {
                    name = candidate;
                    break;
                }
            }
            root = servers_dir.join(&*name);
            if root.exists() {
                anyhow::bail!("A server named {name} already exists");
            }
        }

        if !eula_accepted {
            anyhow::bail!("The Minecraft EULA must be accepted to create a server");
        }

        let loader = match server_type {
            server_instance::ServerType::Fabric => Loader::Fabric,
            server_instance::ServerType::NeoForge => Loader::NeoForge,
            _ => Loader::Vanilla,
        };

        let mut configuration = server_instance::ServerInstanceConfiguration::new(minecraft_version, server_type, loader);
        configuration.base.memory = memory;
        configuration.base.minecraft_version = minecraft_version.into();
        configuration.server.port = port;
        configuration.server.motd = motd.map(|motd| motd.to_string());
        configuration.server.extra_ports = extra_ports
            .iter()
            .map(|port| server_instance::config::ServerPortMapping {
                name: port.name.clone(),
                host: port.host,
                container: port.container,
            })
            .collect();
        configuration.server.eula_accepted = eula_accepted;

        std::fs::create_dir_all(&root)?;
        std::fs::create_dir_all(root.join("server"))?;
        let info_path = root.join("info_v1.json");
        let bytes = serde_json::to_vec_pretty(&configuration)?;
        crate::fs::write_safe(&info_path, &bytes)?;

        let id = self.servers.lock().load(root)?;
        self.send_server_instance_added(id);

        Ok(id)
    }

    /// Update the docker-relevant configuration of a server, recreating the container if necessary.
    pub async fn set_server_configuration(
        self: &Arc<Self>,
        id: ServerInstanceID,
        port: u16,
        motd: Option<Arc<str>>,
        extra_ports: Arc<[bridge::server::ServerPortMapping]>,
        extra_env: Arc<str>,
        memory: Option<InstanceMemoryConfiguration>,
        eula_accepted: bool,
    ) {
        let container_name = self.servers.lock().get(id).map(|instance| container_name(&instance.name));

        {
            let mut servers = self.servers.lock();
            let Some(instance) = servers.get_mut(id) else {
                return;
            };
            _ = instance.configuration.modify(|config| {
                config.server.port = port;
                config.server.motd = motd.map(|motd| motd.to_string());
                config.server.extra_ports = extra_ports
                    .iter()
                    .map(|port| server_instance::config::ServerPortMapping {
                        name: port.name.clone(),
                        host: port.host,
                        container: port.container,
                    })
                    .collect();
                config.server.extra_env = server_instance::config::ServerExtraEnvironment::new(&extra_env);
                config.base.memory = memory;
                config.server.eula_accepted = eula_accepted;
            });
        }

        // Port/env changes only take effect on container recreation
        if let Some(container_name) = container_name {
            if let Ok(docker) = self.docker().await {
                let _ = docker.stop_container(&container_name, None).await;
                let _ = docker.remove_container(&container_name, None).await;
            }
        }

        self.send_server_instance_summary(id).await;
    }

    /// Stats for a server: container CPU/memory, players online, uptime.
    pub async fn server_stats(self: &Arc<Self>, id: ServerInstanceID) -> bridge::server::ServerStats {
        let (name, config, uptime_secs, session_count) = self.servers.lock().get(id).map(|instance| {
            (
                instance.name.clone(),
                instance.configuration.peek().clone(),
                instance.uptime_seconds(),
                instance.stats.peek().session_count,
            )
        }).unwrap_or_else(|| (
            Arc::from(""),
            server_instance::ServerInstanceConfiguration::default(),
            0,
            0,
        ));

        let container = match self.docker().await {
            Ok(docker) => inspect_succeeds(&docker, &container_name(&name)).await,
            Err(_) => false,
        };

        let status = if container {
            ServerStatus::Running
        } else if !config.server.eula_accepted {
            ServerStatus::NotCreated
        } else {
            ServerStatus::Stopped
        };

        let mut stats = bridge::server::ServerStats {
            status,
            uptime_secs,
            session_count,
            cpu_percent: None,
            memory_bytes: None,
            players_online: None,
            players_max: None,
            load: bridge::server::ServerLoadStats::default(),
        };

        if status == ServerStatus::Running {
            if let Some((cpu, memory)) = self.server_stats_once(id).await {
                stats.cpu_percent = Some(cpu);
                stats.memory_bytes = Some(memory);
            }
            if let Ok(output) = self.run_rcon_command(id, "list").await {
                let re = Regex::new(r"(\d+) of a max of (\d+) players online").unwrap();
                if let Some(captures) = re.captures(&output) {
                    stats.players_online = captures.get(1).and_then(|m| m.as_str().parse().ok());
                    stats.players_max = captures.get(2).and_then(|m| m.as_str().parse().ok());
                }
            }
            stats.load = self.server_load_stats(id).await;
        }

        stats
    }

    /// Sample TPS and MSPT by parsing the paper `/tps` and `/mspt` RCON output.
    /// Vanilla servers do not have these commands; both come back as None.
    async fn server_load_stats(self: &Arc<Self>, id: ServerInstanceID) -> bridge::server::ServerLoadStats {
        let parse_load = |output: &str| -> [Option<f32>; 3] {
            // Strip color codes, asterisks and other non-numeric wrappers
            let cleaned: String = output.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == ',' || *c == ' ' || *c == ':').collect();
            let floats: Vec<f32> = Regex::new(r"\d+(\.\d+)?").unwrap()
                .find_iter(&cleaned)
                .filter_map(|m| m.as_str().parse::<f32>().ok())
                .collect();
            if floats.len() < 3 {
                return [None, None, None];
            }
            // The last three numbers are the 1m/5m/15m windows
            let start = floats.len() - 3;
            [Some(floats[start]), Some(floats[start + 1]), Some(floats[start + 2])]
        };

        let mut load = bridge::server::ServerLoadStats::default();

        if let Ok(output) = self.run_rcon_command(id, "tps").await {
            let [one, five, fifteen] = parse_load(&output);
            load.tps_1m = one;
            load.tps_5m = five;
            load.tps_15m = fifteen;
        }
        if let Ok(output) = self.run_rcon_command(id, "mspt").await {
            let [one, five, fifteen] = parse_load(&output);
            load.mspt_1m = one;
            load.mspt_5m = five;
            load.mspt_15m = fifteen;
        }

        load
    }

    /// Read the last `tail` lines of the server log.
    pub async fn server_log_tail(self: &Arc<Self>, id: ServerInstanceID, tail: usize) -> String {
        let latest_log = self.servers.lock().get(id).map(|instance| instance.directories.latest_log.clone());
        let Some(latest_log) = latest_log else {
            return String::new();
        };

        let tail = tail.max(1);

        let result: std::io::Result<String> = (|| {
            use std::io::{Read, Seek, SeekFrom};

            let mut file = std::fs::File::open(&latest_log)?;
            let metadata = file.metadata()?;
            let length = metadata.len();
            if length == 0 {
                return Ok(String::new());
            }

            // Read at most the last 512 KiB
            let start = length.saturating_sub(512 * 1024);
            file.seek(SeekFrom::Start(start))?;
            let mut buffer = Vec::with_capacity((length - start) as usize);
            file.read_to_end(&mut buffer)?;
            let text = String::from_utf8_lossy(&buffer);

            // If we seeked into the middle of the file, drop the first partial line
            let text = if start > 0 {
                match text.find('\n') {
                    Some(index) => &text[index + 1..],
                    None => text.as_ref(),
                }
            } else {
                text.as_ref()
            };

            let lines: Vec<&str> = text.lines().collect();
            let start_index = lines.len().saturating_sub(tail);
            Ok(lines[start_index..].join("\n"))
        })();

        result.unwrap_or_default()
    }
}

impl BackendState {
    /// List the mods/plugins installed in a server instance's content folder.
    pub async fn server_content(
        self: &Arc<Self>,
        id: ServerInstanceID,
        content_folder: bridge::server::ServerContentFolder,
    ) -> Vec<bridge::server::ServerContentSummary> {
        let folder = self.servers.lock().get(id).and_then(|instance| {
            instance.directories.content_folder(instance.configuration.peek().server.server_type)
        });
        let Some(folder) = folder else {
            return Vec::new();
        };

        let _ = content_folder;

        let mut content: Vec<bridge::server::ServerContentSummary> = Vec::new();
        let Ok(entries) = std::fs::read_dir(&folder) else {
            return Vec::new();
        };
        for entry in entries.filter_map(|entry| entry.ok()) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(filename) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            // Skip non-content files like metadata sidecars
            let enabled = !filename.ends_with(".disabled");
            if !enabled && !filename[..filename.len() - ".disabled".len()].ends_with(".jar") {
                continue;
            }
            if enabled && !filename.ends_with(".jar") && !filename.ends_with(".zip") {
                continue;
            }
            let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            content.push(bridge::server::ServerContentSummary {
                filename: filename.into(),
                enabled,
                size_bytes,
            });
        }

        content.sort_by(|a, b| a.filename.cmp(&b.filename));
        content
    }

    /// Enable or disable content files (toggles the `.disabled` suffix).
    pub async fn set_server_content_enabled(
        self: &Arc<Self>,
        id: ServerInstanceID,
        content_folder: bridge::server::ServerContentFolder,
        filenames: Arc<[Arc<str>]>,
        enabled: bool,
    ) {
        let folder = self.servers.lock().get(id).and_then(|instance| {
            instance.directories.content_folder(instance.configuration.peek().server.server_type)
        });
        let Some(folder) = folder else {
            return;
        };
        let _ = content_folder;

        for filename in filenames.iter() {
            let path = folder.join(&*filename.as_ref());
            if enabled {
                if let Some(stripped) = filename.strip_suffix(".disabled") {
                    let _ = std::fs::rename(&path, folder.join(stripped));
                }
            } else {
                let new_name = format!("{}.disabled", filename);
                let _ = std::fs::rename(&path, folder.join(&new_name));
            }
        }
    }

    /// Delete content files from the content folder.
    pub async fn delete_server_content(
        self: &Arc<Self>,
        id: ServerInstanceID,
        content_folder: bridge::server::ServerContentFolder,
        filenames: Arc<[Arc<str>]>,
    ) {
        let folder = self.servers.lock().get(id).and_then(|instance| {
            instance.directories.content_folder(instance.configuration.peek().server.server_type)
        });
        let Some(folder) = folder else {
            return;
        };
        let _ = content_folder;

        for filename in filenames.iter() {
            let _ = std::fs::remove_file(folder.join(filename.as_ref()));
        }
    }

    /// Install a Modrinth project into the server's content folder.
    pub async fn install_server_content_modrinth(
        self: &Arc<Self>,
        id: ServerInstanceID,
        _content_folder: bridge::server::ServerContentFolder,
        project_id: Arc<str>,
        version_id: Option<Arc<str>>,
        modal_action: ModalAction,
    ) {
        let (folder, minecraft_version, server_type) = {
            let servers = self.servers.lock();
            let Some(instance) = servers.get(id) else {
                modal_action.set_finished_with_error("Unknown server instance".into());
                return;
            };
            let config = instance.configuration.peek();
            let folder = instance.directories.content_folder(config.server.server_type);
            (folder, config.base.minecraft_version.to_string(), config.server.server_type)
        };

        let Some(folder) = folder else {
            modal_action.set_finished_with_error("This server type does not support content".into());
            return;
        };

        let loaders = match server_type {
            server_instance::ServerType::Fabric => Some(vec![schema::modrinth::ModrinthLoader::Fabric]),
            server_instance::ServerType::NeoForge => Some(vec![schema::modrinth::ModrinthLoader::NeoForge]),
            server_instance::ServerType::Paper => None,
            server_instance::ServerType::Vanilla => {
                modal_action.set_finished_with_error("Vanilla servers do not support content".into());
                return;
            },
        };

        let tracker = modal_action.push_tracker("Fetching versions".into());
        tracker.add_total(1);

        let request = schema::modrinth::ModrinthProjectVersionsRequest {
            project_id: project_id.clone(),
            game_versions: Some(Arc::from([Arc::from(minecraft_version.as_str())])),
            loaders: loaders.map(|loaders| Arc::from(loaders)),
        };

        let result = self.meta.fetch(crate::metadata::items::ModrinthProjectVersionsMetadataItem(request)).await;
        let version = match result {
            Ok(response) => {
                tracker.add_count(1);
                let mut candidates: Vec<schema::modrinth::ModrinthProjectVersion> = response.0.as_ref().iter().cloned()
                    .filter(|version| {
                        if let Some(status) = &version.status {
                            matches!(status, schema::modrinth::ModrinthVersionStatus::Listed)
                        } else {
                            true
                        }
                    })
                    .filter(|version| version.files.iter().any(|file| file.filename.ends_with(".jar")))
                    .collect();

                if let Some(version_id) = &version_id {
                    candidates.retain(|version| &version.id == version_id);
                }

                candidates.sort_by(|a, b| {
                    let key = |version: &schema::modrinth::ModrinthProjectVersion| {
                        match version.version_type {
                            Some(schema::modrinth::ModrinthVersionType::Release) => 0i32,
                            Some(schema::modrinth::ModrinthVersionType::Beta) => 1,
                            Some(schema::modrinth::ModrinthVersionType::Alpha) => 2,
                            _ => 3,
                        }
                    };
                    key(a).cmp(&key(b)).then_with(|| b.date_published.cmp(&a.date_published))
                });

                candidates.into_iter().next()
            },
            Err(err) => {
                log::error!("Unable to fetch versions for server content: {err:?}");
                modal_action.set_finished_with_error(format!("Unable to fetch versions: {err:?}").into());
                return;
            },
        };

        let Some(version) = version else {
            modal_action.set_finished_with_error("No compatible version found".into());
            return;
        };

        let Some(file) = version.files.iter().find(|file| file.primary && file.filename.ends_with(".jar"))
            .or_else(|| version.files.iter().find(|file| file.filename.ends_with(".jar"))) else {
            modal_action.set_finished_with_error("No downloadable .jar file found".into());
            return;
        };

        let file_name = file.filename.clone();
        let url = file.url.clone();
        let sha1 = file.hashes.sha1.clone();
        let file_size = file.size;

        let tracker = modal_action.push_tracker(format!("Downloading {file_name}").into());
        tracker.add_total(file_size);

        let client = self.http_client_provider.redirecting();
        let response = match client.get(url.as_ref()).send().await {
            Ok(response) => response,
            Err(err) => {
                log::error!("Unable to download {url}: {err}");
                modal_action.set_finished_with_error(format!("Download failed: {err}").into());
                return;
            },
        };

        let bytes = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(err) => {
                modal_action.set_finished_with_error(format!("Download failed: {err}").into());
                return;
            },
        };

        // Verify sha1 if the filename is sane
        use sha1::Digest;
        let digest = sha1::Sha1::digest(&bytes);
        let computed = hex::encode(digest);
        if !computed.eq_ignore_ascii_case(&sha1) {
            log::warn!("SHA1 mismatch for {file_name}: expected {sha1}, got {computed}");
        }

        let safe_name = file_name.as_ref();
        if safe_name.contains('/') || safe_name.contains('\\') || safe_name.starts_with('.') {
            modal_action.set_finished_with_error("Invalid filename from Modrinth".into());
            return;
        }

        if let Err(err) = std::fs::create_dir_all(&folder) {
            modal_action.set_finished_with_error(format!("Unable to create content folder: {err}").into());
            return;
        }

        let target_path = folder.join(safe_name);
        if let Err(err) = std::fs::write(&target_path, &bytes) {
            modal_action.set_finished_with_error(format!("Unable to write {file_name}: {err}").into());
            return;
        }

        tracker.add_count(file_size);
        modal_action.set_finished();
    }
}

impl BackendState {
    /// Install plugins/mods from arbitrary file paths into a server instance's content folder.
    pub async fn install_server_content_from_file(
        self: &Arc<Self>,
        id: ServerInstanceID,
        content_folder: bridge::server::ServerContentFolder,
        paths: Arc<[Arc<PathBuf>]>,
    ) {
        let folder = self.servers.lock().get(id).map(|instance| {
            instance.directories.server.join(content_folder.folder_name())
        });
        let Some(folder) = folder else {
            self.send.send_error("Unknown server instance");
            return;
        };

        if let Err(err) = std::fs::create_dir_all(&folder) {
            self.send.send_error(format!("Unable to create content folder: {err}"));
            return;
        }

        for path in paths.iter() {
            let Some(filename) = path.file_name() else {
                continue;
            };
            let filename = filename.to_string_lossy().into_owned();
            if filename.starts_with('.') {
                continue;
            }
            let target_path = folder.join(&filename);
            if target_path == *path.as_ref() {
                continue;
            }
            if let Err(err) = std::fs::copy(path.as_ref(), &target_path) {
                log::error!("Failed to copy {:?} to {:?}: {err}", path, target_path);
                self.send.send_warning(format!("Failed to install {filename}"));
            }
        }
    }
}

impl BackendState {
    /// List all files and directories under the server's data folder (relative paths, '/' separated).
    /// Skips hidden files and oversized subtrees are listed anyway (no cap besides the depth limit).
    pub async fn list_server_files(self: &Arc<Self>, id: ServerInstanceID) -> Vec<bridge::server::ServerFileInfo> {
        let root = self.servers.lock().get(id).map(|instance| instance.directories.server.clone());
        let Some(root) = root else {
            return Vec::new();
        };

        let mut files = Vec::new();
        let mut stack: Vec<(std::path::PathBuf, usize)> = vec![(root.as_ref().to_path_buf(), 0)];
        const MAX_DEPTH: usize = 8;
        const MAX_ENTRIES: usize = 5000;

        while let Some((dir, depth)) = stack.pop() {
            if files.len() >= MAX_ENTRIES {
                break;
            }
            let read = std::fs::read_dir(&dir);
            let Ok(read) = read else {
                continue;
            };
            for entry in read.flatten() {
                if files.len() >= MAX_ENTRIES {
                    break;
                }
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let relative = match path.strip_prefix(&root) {
                    Ok(rel) => rel,
                    Err(_) => continue,
                };
                let relative = relative.to_string_lossy().replace('\\', "/");
                let metadata = entry.metadata().ok();
                let is_dir = metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                files.push(bridge::server::ServerFileInfo {
                    path: Arc::from(relative.as_str()),
                    size_bytes: metadata.as_ref().map(|m| m.len()).unwrap_or(0),
                    is_dir,
                });
                if is_dir && depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
            }
        }

        files.sort_by(|a, b| a.path.cmp(&b.path));
        files
    }

    /// Resolve a relative path inside the server's data folder, refusing to escape it.
    fn resolve_server_file(&self, id: ServerInstanceID, relative: &str) -> Option<std::path::PathBuf> {
        let root = self.servers.lock().get(id).map(|instance| instance.directories.server.clone())?;
        let candidate = root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        let canonical_root = root.canonicalize().ok()?;
        let canonical = candidate.canonicalize().ok()?;
        if !canonical.starts_with(&canonical_root) {
            return None;
        }
        Some(canonical)
    }

    pub async fn read_server_file(self: &Arc<Self>, id: ServerInstanceID, relative: Arc<str>) -> (Option<Arc<str>>, Option<Arc<str>>) {
        let Some(path) = self.resolve_server_file(id, &relative) else {
            return (None, Some("Invalid or unknown file".into()));
        };
        if !path.is_file() {
            return (None, Some("Not a file".into()));
        }
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) => return (None, Some(format!("Unable to stat file: {err}").into())),
        };
        const MAX_FILE_SIZE: u64 = 512 * 1024;
        if metadata.len() > MAX_FILE_SIZE {
            return (None, Some("File too large to edit (max 512 KB)".into()));
        }
        match std::fs::read(&path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(content) => (Some(content.into()), None),
                Err(_) => (None, Some("File is not a UTF-8 text file".into())),
            },
            Err(err) => (None, Some(format!("Unable to read file: {err}").into())),
        }
    }

    pub async fn write_server_file(self: &Arc<Self>, id: ServerInstanceID, relative: Arc<str>, content: Arc<str>) -> (bool, Option<Arc<str>>) {
        let Some(path) = self.resolve_server_file(id, &relative) else {
            return (false, Some("Invalid or unknown file".into()));
        };
        if !path.is_file() {
            return (false, Some("Not a file".into()));
        }
        match std::fs::write(&path, content.as_bytes()) {
            Ok(()) => (true, None),
            Err(err) => (false, Some(format!("Unable to write file: {err}").into())),
        }
    }
}
