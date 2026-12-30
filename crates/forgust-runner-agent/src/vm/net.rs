//! The network of a VM's services, over netlink (the guest has no `ip`):
//! each has a pair of virtual interfaces, one end the VM's, one its own.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const NLMSG_ERROR: u16 = 2;
const RTM_NEWLINK: u16 = 16;
const RTM_NEWADDR: u16 = 20;
const RTM_NEWROUTE: u16 = 24;
const REQUEST_ACK: u16 = 0x1 | 0x4;
const CREATE_EXCL: u16 = 0x400 | 0x200;
const IFLA_IFNAME: u16 = 3;
const IFLA_LINKINFO: u16 = 18;
const IFLA_NET_NS_PID: u16 = 19;
const IFLA_INFO_KIND: u16 = 1;
const IFLA_INFO_DATA: u16 = 2;
const VETH_INFO_PEER: u16 = 1;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const RTA_GATEWAY: u16 = 5;
const IFF_UP: u32 = 1;
const INET: u8 = libc::AF_INET as u8;

/// A pair of interfaces: `name` here, `eth0` in the network namespace of
/// process `pid`.
pub fn pair(name: &str, pid: i32) -> io::Result<()> {
    let mut peer = link(0, 0);
    attr(&mut peer, IFLA_IFNAME, b"eth0\0");
    attr(&mut peer, IFLA_NET_NS_PID, &pid.to_ne_bytes());
    let mut data = Vec::new();
    attr(&mut data, VETH_INFO_PEER, &peer);
    let mut info = Vec::new();
    attr(&mut info, IFLA_INFO_KIND, b"veth");
    attr(&mut info, IFLA_INFO_DATA, &data);
    let mut msg = link(0, 0);
    attr(&mut msg, IFLA_IFNAME, &[name.as_bytes(), b"\0"].concat());
    attr(&mut msg, IFLA_LINKINFO, &info);
    request(RTM_NEWLINK, CREATE_EXCL, &msg)
}

/// Interface `name` up; with an address (of a /30), given it first.
pub fn up(name: &str, address: Option<[u8; 4]>) -> io::Result<()> {
    // SAFETY: a NUL-terminated string that lives for the call
    let index = unsafe { libc::if_nametoindex(CString::new(name)?.as_ptr()) };
    if index == 0 {
        return Err(io::Error::last_os_error());
    }
    if let Some(a) = address {
        let mut msg = vec![INET, 30, 0, 0];
        msg.extend(index.to_ne_bytes());
        attr(&mut msg, IFA_LOCAL, &a);
        attr(&mut msg, IFA_ADDRESS, &a);
        request(RTM_NEWADDR, CREATE_EXCL, &msg)?;
    }
    request(RTM_NEWLINK, 0, &link(index, IFF_UP))
}

pub fn default_route(gateway: [u8; 4]) -> io::Result<()> {
    // the main table, set at boot, universal, unicast
    let mut msg = vec![INET, 0, 0, 0, 254, 3, 0, 1, 0, 0, 0, 0];
    attr(&mut msg, RTA_GATEWAY, &gateway);
    request(RTM_NEWROUTE, CREATE_EXCL, &msg)
}

/// `struct ifinfomsg`: interface `index`, with `flags` set.
fn link(index: u32, flags: u32) -> Vec<u8> {
    [[0; 4], index.to_ne_bytes(), flags.to_ne_bytes(), flags.to_ne_bytes()].concat()
}

/// Add an attribute: length, kind, data, padded to 4 bytes.
fn attr(to: &mut Vec<u8>, kind: u16, data: &[u8]) {
    to.extend((data.len() as u16 + 4).to_ne_bytes());
    to.extend(kind.to_ne_bytes());
    to.extend(data);
    to.resize(to.len().next_multiple_of(4), 0);
}

/// Send one request and read the kernel's verdict.
fn request(kind: u16, flags: u16, body: &[u8]) -> io::Result<()> {
    let mut msg = Vec::with_capacity(16 + body.len());
    msg.extend((16 + body.len() as u32).to_ne_bytes());
    msg.extend(kind.to_ne_bytes());
    msg.extend((REQUEST_ACK | flags).to_ne_bytes());
    msg.extend([1, 0, 0, 0, 0, 0, 0, 0]);
    msg.extend(body);
    let mut answer = [0u8; 4096];
    // SAFETY: the descriptor is checked, then owned; the buffers live for the calls
    let n = unsafe {
        let fd = libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_ROUTE);
        super::check(fd)?;
        let fd = OwnedFd::from_raw_fd(fd);
        if libc::send(fd.as_raw_fd(), msg.as_ptr().cast(), msg.len(), 0) < 0 {
            return Err(io::Error::last_os_error());
        }
        libc::recv(fd.as_raw_fd(), answer.as_mut_ptr().cast(), answer.len(), 0)
    };
    if n < 20 || answer[4..6] != NLMSG_ERROR.to_ne_bytes() {
        return Err(io::Error::other("netlink gave no verdict"));
    }
    match i32::from_ne_bytes([answer[16], answer[17], answer[18], answer[19]]) {
        0 => Ok(()),
        e => Err(io::Error::from_raw_os_error(-e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_are_padded_but_say_their_own_length() {
        let mut b = Vec::new();
        attr(&mut b, 3, b"eth0\0");
        assert_eq!(b.len(), 12);
        assert_eq!((u16::from_ne_bytes([b[0], b[1]]), u16::from_ne_bytes([b[2], b[3]])), (9, 3));
        assert_eq!(link(7, IFF_UP).len(), 16);
    }

    #[test]
    fn the_kernels_verdict_is_read() {
        // as any user: no such interface, or not allowed to change it
        assert!(up("forgust-none", None).is_err());
        assert!(default_route([192, 0, 2, 1]).is_err());
    }
}
