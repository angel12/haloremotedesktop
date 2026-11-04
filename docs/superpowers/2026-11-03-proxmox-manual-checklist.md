# Proxmox Console — manual checklist

Spec: `docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md` (§10). Run it against a real Proxmox VE, on the Mac, an iPad and an iPhone. You need:
- a VM and a container you can restart freely;
- an API token with `VM.Console`, `VM.Audit` and `VM.PowerMgmt` on `/vms`, and a second token with only `VM.Console` and `VM.Audit`;
- if you can, a cluster of two or more nodes.

Tick each box, and write down anything odd next to it: what you did, what you saw, and the time.

## 1. Setting up

- [ ] **Add the computer.** Add a computer with the server's address and one **Proxmox Console** connection.
  - [ ] The connection's port is 8006.
  - [ ] Its settings show **Guest: None chosen**, with **Choose…** and **Advanced**.
- [ ] **No token yet.** **Choose…** says to choose a credential with an API token first, and offers **How to Make a Token…**.
  - [ ] The help names `VM.Console`, `VM.Audit` and `VM.PowerMgmt`, and the token ID's form `user@realm!name`.
- [ ] **The token.** Make a credential with the full token ID as its user name and the secret as its password, and choose it for the computer.
  - [ ] Editing that credential shows **Token ID (user@realm!name)** and **Secret**.
- [ ] **A self-signed certificate.** On a server with Proxmox's own certificate, **Choose…** shows **Trust This Server?**.
  - [ ] The server line leaves out `:8006`.
  - [ ] It says the certificate is self-signed, and why the name differs if you used an address the certificate doesn't list.
  - [ ] **Trust and Continue** lists the guests.
- [ ] **A trusted certificate.** On a server with a Let's Encrypt (ACME) certificate and its DNS name, **Choose…** lists the guests at once, with no question.
- [ ] **The list.** Guests show name, ID, node, VM or CT, and a green dot when running. Searching by name, ID and node works.
- [ ] **Picking.** Pick the VM. The Guest row reads "*name* · VM *id* on *node*".
- [ ] **Typing.** Under Advanced, change to the container's node and ID, set Type to Container, and **Save Guest**.
  - [ ] The row reads "CT *id* on *node*" (no name).
  - [ ] Picking it from the list again adds the name.

## 2. Consoles

- [ ] **The VM's console.** Connect to the VM.
  - [ ] The certificate isn't asked again (the picker pinned it).
  - [ ] The console draws, and the keyboard and pointer work.
  - [ ] Clipboard: Paste to Remote works where the guest supports it.
- [ ] **The container's console.** Connect to the container.
  - [ ] It opens at the window's size; a text console fills the view.
- [ ] **The token prompt.** Set the connection's credential to **Ask when connecting** and connect.
  - [ ] The sheet shows **Token ID** and **Secret**, and **How to Make a Token…**.
  - [ ] A wrong secret says "The API token was rejected." and asks again.
  - [ ] **Save to this computer** saves it, and the next connect doesn't ask.
- [ ] **A changed certificate.** Renew the node's certificate (`pvecm updatecerts --force`, then restart `pveproxy`), and connect.
  - [ ] **Certificate Changed** shows the previous fingerprint, with Cancel as the default (Return cancels on the Mac).
  - [ ] Connect replaces the pin.

## 3. Power

- [ ] **The menu.** In the VM's tab, open the power menu (the toolbar's power button).
  - [ ] The header reads "Running · up …".
  - [ ] It offers Reboot, Shut Down, Reset and Stop.
  - [ ] In the container's tab there's no Reset.
- [ ] **Each question.** Each item asks first, with Cancel as the default.
  - [ ] Reset and Stop's buttons are red.
  - [ ] Cancel does nothing (the guest's task log in Proxmox shows no new task).
- [ ] **Reboot.** The VM reboots, and the console redraws without "Reconnecting" lasting long.
  - [ ] The container's console drops, and reconnects by itself once the container is back.
- [ ] **Reset** (VM). It resets, and the console redraws.
- [ ] **Shut Down.** The guest shuts down, and the tab shows "*name* is off" with **Start** and **Close**.
  - [ ] The tab bar's dot is grey and nothing retries.
- [ ] **Start.** **Start** shows "Starting *name*…", and the console comes back.
- [ ] **Stop.** The guest stops at once, and the off screen shows.
- [ ] **A guest ignoring Shut Down.** In a VM without the guest agent or ACPI handling (or with shutdown blocked), Shut Down.
  - [ ] After 2 minutes a notice says it's still running and that Stop turns it off.
- [ ] **A reboot from inside.** Reboot the guest from its own console.
  - [ ] The console keeps going (a VM) or reconnects (a container); it doesn't show the off screen.
- [ ] **A stopped guest on connect.** Stop the guest in Proxmox's web UI, close the tab, and connect.
  - [ ] **Start *name*?** asks first. Cancel leaves the tab not connected; Start starts it and connects.
- [ ] **No power permission.** With the second token (no `VM.PowerMgmt`), Reboot shows "This token can't power-manage *name* (needs VM.PowerMgmt)".
  - [ ] The console stays connected.

## 4. Devices and clusters

- [ ] **iPad.** Connect, use touch in both modes, and use the power menu from the toolbar.
- [ ] **iPhone.** Connect; the floating toolbar has the power button; the off screen fits the screen.
- [ ] **A cluster.** Point the computer at one node, and pick a guest that runs on another node.
  - [ ] The console opens (Proxmox forwards it).
  - [ ] Power actions work.
- [ ] **Errors read well.** Choose a guest that doesn't exist (Advanced, an unused ID).
  - [ ] Connecting says "No guest *id* on *node*." with Edit Connection.
- [ ] **Sync.** On a second device with iCloud sync, the Proxmox computer, its guest and its pinned certificate arrive.
  - [ ] Connecting there doesn't ask about the certificate.
