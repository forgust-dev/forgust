# The micro-VM executor's guest

A guest is a Linux kernel (`kernel.config`, over `x86_64_defconfig`) and the
step agent, which is its init: no distribution. The Dockerfile makes the
kernel and pasta, and fetches Cloud Hypervisor:

```sh
docker buildx build --output type=local,dest=$HOME/microvm crates/forgust-runner/guest   # [microvm] bin_dir
```

The VMs' tests need `/dev/kvm`, that folder, and a static agent in it:

```sh
RUSTFLAGS="-C target-feature=+crt-static" cargo build --release -p forgust-runner-agent \
  --target x86_64-unknown-linux-gnu --target-dir target/static
cp target/static/x86_64-unknown-linux-gnu/release/forgust-runner-agent ~/microvm/
FORGUST_TEST_MICROVM=~/microvm cargo test -p forgust-runner --lib microvm -- --ignored
```

A whole pipeline in them, with a server (it listens on Docker's bridge, which
the VMs reach; `FORGUST_TEST_HOST_ADDRESS` names another address of the host):

```sh
FORGUST_TEST_MICROVM=~/microvm FORGUST_TEST_AGENT=~/microvm/forgust-runner-agent \
  cargo test -p forgust-server --test m29_docker_executor micro_vms
```
