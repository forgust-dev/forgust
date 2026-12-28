//! Docker actions in a job's VM: an image's disk added to the VM while it
//! runs, its program beside the job's ([`ToGuest::Container`]).
//!
//! A Dockerfile is built by BuildKit, itself such a program. A local
//! action's, in the job's VM, for the job alone; a repository's, whose image
//! this runner keeps for its later jobs, in a VM of its own, where no job's
//! step nor service had a word.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use forgust_runner_protocol::agent::{self, ContainerRun};
use forgust_runner_protocol::job::{Image, Job};
use forgust_runner_protocol::vm::{self, Names, Program, Root, ToGuest};
use tokio::sync::watch;

use super::image::{ImageDisk, Meta};
use super::vmm::{DNS, Disk, Spec, Vm};
use super::{Inner, empty_disk, with_path};
use crate::actions::{Say, Want, pinned, stop_asked, unless_stopped};
use crate::agent_session::{SharedActions, lock};
use crate::executor::Log;
use crate::functions::Functions;

/// Where a build finds its context and leaves its image, in BuildKit's container.
const CONTEXT: &str = "/context";
const BUILT: &str = "/built";

/// What an action's container needs of its job.
#[derive(Clone)]
pub(super) struct Place {
    pub(super) inner: Arc<Inner>,
    pub(super) job: Arc<Job>,
    pub(super) vm: Arc<Vm>,
    pub(super) names: Names,
    /// The images built in the job's VM, by their folder.
    pub(super) built: Arc<Mutex<HashMap<String, Meta>>>,
}

impl Place {
    /// Run the container `run` asks for, to its end, then say so.
    pub(super) async fn run(
        self,
        n: usize,
        run: ContainerRun,
        want: Result<Want, String>,
        (state, mut stopped): (SharedActions, watch::Receiver<bool>),
        say: Say,
        log: Log,
    ) {
        let ran = async {
            let (root, meta) = self.image(n, want?, &state, &say, &mut stopped, &log).await?;
            let entrypoint = run.entrypoint.map(|e| vec![e]);
            let mut env = with_path(&meta);
            env.extend(run.env);
            // the workspace is in `/github`: after it, or it would be hidden
            let mut binds = vec![(in_job(agent::WORKSPACE), agent::CONTAINER_WORKSPACE.into())];
            // a job without actions, which may still check out, has none
            if !say.checkout {
                binds.insert(0, (in_job(agent::GITHUB_DIR), agent::CONTAINER_GITHUB.into()));
            }
            let program = Program {
                id: format!("action{n}"),
                host: format!("action{n}"),
                network: None,
                root,
                argv: meta.argv(entrypoint.as_deref(), Some(&run.args)),
                env,
                user: meta.user,
                directory: agent::CONTAINER_WORKSPACE.into(),
                volumes: meta.volumes,
                binds,
                names: self.names.clone(),
            };
            self.vm.container(program, &say, &mut stopped).await.map_err(|e| Some(format!("{e:#}")))
        };
        let ran = ran.await;
        say.ended(ran).await;
    }

    /// The image wanted, where the job's VM has it. An error of None: stopped before.
    async fn image(
        &self,
        n: usize,
        want: Want,
        state: &SharedActions,
        say: &Say,
        stopped: &mut watch::Receiver<bool>,
        log: &Log,
    ) -> Result<(Root, Meta), Option<String>> {
        let failed = |e: anyhow::Error| Some(format!("{e:#}"));
        match want {
            Want::Pull { image, report } => {
                let pull = self.inner.image(&image, self.job.own_registry.as_deref(), log);
                let pulled = unless_stopped(stopped, pull).await.ok_or(None)?;
                let pulled = pulled.map_err(|e| Some(say.not_pulled(format!("image {}: {e:#}", image.name))))?;
                if let Some(reference) = report {
                    lock(state).pins.insert(reference.clone(), pinned(&image.name, &pulled.digest));
                    log.pinned(&reference, &pulled.digest);
                }
                Ok((self.vm.add_disk(&pulled.disk).await.map_err(failed)?, pulled.meta))
            }
            Want::Build { context, dockerfile, tag, .. } => {
                let kept = self.build_kept(context, &dockerfile, &tag, say, stopped, log).await?;
                Ok((self.vm.add_disk(&kept.disk).await.map_err(failed)?, kept.meta))
            }
            Want::BuildLocal { key, folder, dockerfile, tag } => {
                say.line(&format!("Building the action's image {tag}")).await;
                let builder = unless_stopped(stopped, self.builder(log)).await.ok_or(None)?.map_err(failed)?;
                let root = self.vm.add_disk(&builder.disk).await.map_err(failed)?;
                let to = format!("/job/images/{n}");
                let build = Build { n, root, context: in_job(&folder), dockerfile: &dockerfile, to: &to, disk: None, names: &self.names };
                let meta = build.run(&self.vm, &builder.meta, say, stopped).await?;
                lock(state).local.insert(key, to.clone());
                self.built.lock().unwrap_or_else(|e| e.into_inner()).insert(to.clone(), meta.clone());
                Ok((Root::Folder(to), meta))
            }
            Want::Built(folder) => {
                let meta = self.built.lock().unwrap_or_else(|e| e.into_inner()).get(&folder).cloned();
                Ok((Root::Folder(folder), meta.ok_or_else(|| Some("its image is gone".to_owned()))?))
            }
        }
    }

    async fn builder(&self, log: &Log) -> Result<ImageDisk> {
        let image = Image::new(self.inner.cfg.builder_image.clone());
        // the runner's choice: not from the job's registry
        let disk = self.inner.image(&image, None, log).await;
        disk.with_context(|| format!("BuildKit's image {} (`[microvm] builder_image`)", image.name))
    }

    /// The image `tag` of a repository's action, built from the runner's copy
    /// (`context`) unless this runner has it. Another job building it
    /// meanwhile is waited for.
    async fn build_kept(
        &self,
        context: PathBuf,
        dockerfile: &str,
        tag: &str,
        say: &Say,
        stopped: &mut watch::Receiver<bool>,
        log: &Log,
    ) -> Result<ImageDisk, Option<String>> {
        let failed = |e: anyhow::Error| Some(format!("{e:#}"));
        let (inner, functions) = (&self.inner, &self.inner.shared.functions);
        let _building = unless_stopped(stopped, functions.pulling(&format!("vm-build:{tag}"))).await.ok_or(None)?;
        if let Some(kept) = inner.images.kept(tag) {
            say.line(&format!("Using the action's image {tag}")).await;
            return Ok(kept);
        }
        say.line(&format!("Building the action's image {tag}")).await;
        let made = async {
            let builder = self.builder(log).await?;
            let one = inner.images.one_builder().await?;
            let incoming = inner.images.incoming()?;
            let (target, own) = (incoming.disk(), incoming.path().join("own.ext4"));
            empty_disk(&target, super::image::IMAGE_DISK).await?;
            empty_disk(&own, inner.cfg.disk_gb << 30).await?;
            let disk = |path, read_only| Disk { path, read_only };
            let spec = Spec {
                mode: vm::MODE_JOB,
                cpus: inner.cfg.cpus,
                memory_mb: inner.cfg.memory_mb,
                disks: vec![disk(builder.disk, true), disk(own, false), disk(target, false)],
                node: None,
            };
            let vm = Vm::start(&inner.parts, incoming.path(), &spec)?;
            let folder = "/job/context".to_owned();
            vm.unpack(&folder, false, |tx| Functions::send(context, tx)).await.context("sending the action's files")?;
            anyhow::Ok((one, incoming, vm, folder, builder.meta))
        };
        let (_one, incoming, vm, context, builder) = unless_stopped(stopped, made).await.ok_or(None)?.map_err(failed)?;
        let names = Names { dns: DNS.into(), hosts: vec![] };
        let root = Root::Device("/dev/vda".into());
        let build = Build { n: 0, root, context, dockerfile, to: "/job/image", disk: Some("/dev/vdc"), names: &names };
        let meta = build.run(&vm, &builder, say, stopped).await?;
        drop(vm);
        inner.images.keep_as(incoming, tag, &meta).await.map_err(failed)
    }
}

/// A Dockerfile's build in a VM.
struct Build<'a> {
    n: usize,
    /// BuildKit's image.
    root: Root,
    /// The context's folder in the VM.
    context: String,
    dockerfile: &'a str,
    /// Where the image goes: a folder of the VM, on `disk` if any.
    to: &'a str,
    disk: Option<&'a str>,
    /// The names its steps know: the job's services, for a local action.
    names: &'a Names,
}

impl Build<'_> {
    async fn run(self, vm: &Vm, builder: &Meta, say: &Say, stopped: &mut watch::Receiver<bool>) -> Result<Meta, Option<String>> {
        let layout = format!("/job/built/{}", self.n);
        let mut argv: Vec<String> =
            ["buildctl-daemonless.sh", "build", "--progress=plain", "--frontend=dockerfile.v0"].map(Into::into).into();
        argv.push(format!("--local=context={CONTEXT}"));
        argv.push(format!("--local=dockerfile={CONTEXT}"));
        argv.push(format!("--opt=filename={}", self.dockerfile));
        let hosts = self.names.hosts.iter().flat_map(|(a, names)| names.iter().map(move |n| format!("{n}={a}")));
        let hosts = hosts.collect::<Vec<_>>().join(",");
        if !hosts.is_empty() {
            argv.push(format!("--opt=add-hosts={hosts}"));
        }
        argv.push(format!("--output=type=oci,tar=false,dest={BUILT},compression=uncompressed,force-compression=true"));
        let program = Program {
            id: format!("build{}", self.n),
            host: "build".into(),
            network: None,
            root: self.root,
            argv,
            env: with_path(builder),
            user: None,
            directory: "/".into(),
            volumes: builder.volumes.clone(),
            binds: vec![(self.context, CONTEXT.into()), (layout.clone(), BUILT.into())],
            names: self.names.clone(),
        };
        match vm.container(program, say, stopped).await.map_err(|e| Some(format!("building its image: {e:#}")))? {
            Some(0) => {}
            _ if *stopped.borrow() => return Err(None),
            code => {
                let code = code.map_or("nothing".into(), |c| c.to_string());
                return Err(Some(format!("building its image failed (BuildKit exited with {code})")));
            }
        }
        let assemble = ToGuest::Assemble { layout, to: self.to.to_owned(), disk: self.disk.map(ToOwned::to_owned) };
        let answer = async {
            let a = vm.answer(&assemble).await?.ok().map_err(anyhow::Error::msg)?;
            Meta::of(a.config.unwrap_or_default().as_bytes())
        };
        tokio::select! {
            r = answer => r.map_err(|e| Some(format!("its built image: {e:#}"))),
            () = stop_asked(stopped) => Err(None),
        }
    }
}

/// `path` of the job, as its VM's init sees it.
fn in_job(path: &str) -> String {
    format!("{}{path}", vm::JOB_ROOT)
}
