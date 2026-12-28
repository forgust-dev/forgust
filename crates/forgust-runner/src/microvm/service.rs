//! A job's services, in its VM: all started, then waited for until
//! their health checks pass, as the Docker executor does.

use forgust_runner_protocol::job::{HealthCheck, Job, Service};
use forgust_runner_protocol::vm::{Names, Program, Root, ToGuest, service_address};

use super::image::ImageDisk;
use super::vmm::{DNS, Vm};
use super::with_path;
use crate::agent_session::{Failure, system};
use crate::executor::Log;
use crate::health::Waiting;

/// What the job and its services find the services by: name and aliases.
pub(super) fn names(services: &[Service]) -> Names {
    let hosts = services.iter().enumerate().map(|(i, s)| {
        let [a, b, c, d] = service_address(i as u8);
        let names = std::iter::once(&s.name).chain(&s.aliases);
        // each is a word of a line of /etc/hosts
        let names = names.filter(|n| !n.is_empty() && !n.contains(|c: char| c.is_whitespace() || c == '#')).cloned();
        (format!("{a}.{b}.{c}.{d}"), names.collect())
    });
    Names { dns: DNS.into(), hosts: hosts.collect() }
}

/// Start the services of `job`, of `images` at `devices`.
pub(super) async fn start(vm: &Vm, job: &Job, images: &[ImageDisk], devices: &[String], names: &Names, log: &Log) -> Result<(), Failure> {
    for (i, (s, (image, device))) in job.services.iter().zip(images.iter().zip(devices)).enumerate() {
        log.line(&format!("Starting service {} ({})", s.name, s.image.name));
        let mut env = with_path(&image.meta);
        env.extend(s.env.iter().map(|e| (e.name.clone(), e.value.clone())));
        let run = Program {
            id: id(i),
            host: s.name.clone(),
            network: Some(i as u8),
            root: Root::Device(device.clone()),
            binds: vec![],
            argv: image.meta.argv(s.image.entrypoint.as_deref(), s.command.as_deref()),
            env,
            user: image.meta.user.clone(),
            directory: image.meta.directory.clone().unwrap_or_else(|| "/".into()),
            volumes: image.meta.volumes.clone(),
            names: names.clone(),
        };
        vm.ask(&ToGuest::Service(run)).await.map_err(|e| system(format!("starting service {}: {e:#}", s.name)))?;
    }
    Ok(())
}

/// Wait until the services with a check are healthy.
pub(super) async fn healthy(vm: &Vm, job: &Job, log: &Log) -> Result<(), Failure> {
    for (i, s) in job.services.iter().enumerate() {
        if let Some(h) = &s.health {
            wait_healthy(vm, id(i), s, h, log).await?;
        }
    }
    Ok(())
}

/// Service `i`'s in the VM.
fn id(i: usize) -> String {
    format!("service{i}")
}

async fn wait_healthy(vm: &Vm, id: String, s: &Service, h: &HealthCheck, log: &Log) -> Result<(), Failure> {
    let mut waiting = Waiting::new(s, h, log);
    let check = ToGuest::Check { id, command: h.command.clone(), timeout_ms: h.timeout_ms.max(100) };
    loop {
        waiting.checking();
        let answer = vm.answer(&check).await.map_err(|e| system(format!("checking service {}: {e:#}", s.name)))?;
        let Some(why) = answer.error else {
            waiting.healthy();
            return Ok(());
        };
        // no point in waiting
        if answer.stopped {
            return Err(waiting.stopped(why, &answer.output));
        }
        match waiting.failed() {
            Some(wait) => tokio::time::sleep(wait).await,
            None => return Err(waiting.gave_up(&answer.output)),
        }
    }
}
