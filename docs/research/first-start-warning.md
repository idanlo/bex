# The warning at the first start, and how to avoid it

Research from 2026-12-25, about `bex.exe` 0.1.3: unsigned, x86-64, started on PCs without internet.

How to read the claims:

- **[VM]** seen in a Windows VM: Windows 11 Pro 24H2, build 26100.4349, ARM64, not in a domain. The pictures are in `~/.cache/bex/shots/warning/`; the name in brackets is the file
- **[MS]** stated by Microsoft's documentation
- **[EL]** stated on the blog of Eric Lawrence, an engineer of Edge and Defender. First-hand, but not official
- **[other]** another source
- **[inferred]** reasoned, not tested

**Nothing here was seen on Windows 10, on an Intel PC, in a company domain, or with a company's or a public certificate.** "Offline" in the VM means: a firewall rule stopped `smartscreen.exe` (and Edge, for the download cases).
Where documentation and experiment disagree, this note follows the experiment, for Windows 11.

## The short version

1. The question does not come from anything Bex does. It comes from a hidden note on the file, the **mark of the web** (the stream `Zone.Identifier`, `ZoneId=3` for "internet"), or from the **address of the share** that the file is started from.
2. A copy on the PC's own disk without the mark starts without a question, also offline **[VM]** (`c1`, `c8-unblock-file`).
3. Pressing **Run** does not help for the next time. The mark stays and the question comes again **[VM]** (`c3-first`, `c3-second`).
4. The cure is a way to the PC that adds no mark: an unmarked file on a share that Windows counts as **Local intranet**, or IT's own software distribution.
5. A server counts as intranet by itself only under its **short name** (`\\server\share`). A name with dots or an IP address counts as internet, also behind a drive letter, until IT lists it.
6. **Signing does not remove the question offline.** A trusted signature only put a name in place of "Unknown Publisher" **[VM]** (`c9-signed-unreachable`).

## 1. The windows

| Window | Words | Buttons | Comes when | Again at the next start |
| --- | --- | --- | --- | --- |
| SmartScreen, offline (blue) | "SmartScreen can't be reached right now. Check your Internet connection. Microsoft Defender SmartScreen is unreachable and can't help you decide if this app is ok to run." Publisher, File Type, App **[VM]** (`c3-first`) | Run, Don't Run | File on the PC's disk, marked as internet, SmartScreen on, service not reachable | Yes **[VM]** (`c3-second`) |
| SmartScreen, online (blue) | "Windows protected your PC" **[EL]** | Don't run; Run anyway after "More info" | The same, and the service does not know the file | On Windows 11 a successful check removes the mark **[EL]**. Not seen: see below |
| "Open File - Security Warning" (grey) | "We can't verify who created this file. Are you sure you want to run this file?" and "This file is in a location outside your local network." **[VM]** (`c7-share-dotted-first`) | Run, Cancel. No "Always ask" box | Started directly from a share that counts as internet. The file needs no mark | Yes **[VM]** (`c7-share-dotted-second`) |
| Edge, online | "bex.exe isn't commonly downloaded. Make sure you trust bex.exe before you open it." **[VM]** (`c6-edge-dotted`) | "...", Keep, Keep anyway | At the download | Once per download |
| Edge, offline | "Microsoft Defender SmartScreen was not able to scan bex.exe. You shouldn't keep it unless you're sure it's safe." **[VM]** (`c6-edge-unreachable`) | "...", Delete or Keep | At the download, even from `http://localhost` | Once per download |
| Smart App Control (Windows 11) | Not seen | None to let one program through **[MS]** | It is on, and the program is neither known nor signed by a public authority. Off on PCs managed by a company **[MS]** | Yes |

A "Run" button that comes offline is therefore either the blue window (marked file on the disk) or the grey one (started from a share).

### What decides

- **The mark.** `ZoneId` 0 this PC, 1 Local intranet, 2 Trusted sites, 3 Internet, 4 Restricted **[MS]**. With 1 and with 2 there was no question offline **[VM]** (`c5-zone1-unreachable`, `c5-zone2-unreachable`).
- **The place it is started from.** A name without dots is intranet, by the ["dot rule"](https://learn.microsoft.com/en-us/archive/blogs/ieinternals/the-intranet-zone) **[MS]**. `files.example.test` and `127.0.0.1` asked; the PC's own short name and `localhost` did not **[VM]**. On a PC that is neither in a domain nor on a managed network the automatic intranet rules can be off **[MS]**; the VM is not in a domain and the short name worked there.
- **Copying from such a share marks the copy.** File Explorer [does this since summer 2024](https://textslashplain.com/2016/04/04/downloads-and-the-mark-of-the-web/) **[EL]**. In the VM the copies from the dotted name, from the IP address and from a drive mapped to the dotted name got `ZoneId=3`, although the original had no mark. The copy from the mapped drive then showed the blue window **[VM]** (`c7-copy-mapped-start`). The copy from the short name got none, nor did `Copy-Item` in PowerShell from the dotted name **[VM]**.
- **How it is started.** Only starts through the shell (`ShellExecuteEx`) look at the mark; `CreateProcess` does not **[EL]**.

### Where the experiment differs from the documentation

- **SmartScreen switched off.** Documented **[EL]**: the grey window takes over for a marked file. In the VM Bex simply started, four times, by policy and by setting **[VM]** (`c4-first`, `c4-policy-off-explorer-restarted`, `c4-setting-off`). Why is not known.
- **Online, marked, unsigned.** Expected: "Windows protected your PC". In the VM there was no window, not even for a copy with changed bytes that Microsoft cannot have known **[VM]** (`c2-first`, `c2-changed-bytes-first`). The mark stayed, so this was not the documented removal after a successful check. Do not promise it: Edge on the same VM did object to the file.

## 2. Every way of getting the file, on a PC without internet

"Dotted" means a name with dots, an IP address, or a drive mapped to one of them, not listed by IT.

| Way | Mark on the copy | What Windows shows | Source |
| --- | --- | --- | --- |
| Unmarked file on a share, short name, copied to the disk | None | Nothing expected: unmarked files on the disk started silently | Mark **[VM]**, start **[inferred]** from `c1` and `c8` |
| The same share, short name, started there | None | Nothing | **[VM]** `c7-share-computername` |
| Dotted share, copied with File Explorer | Internet | Blue window at every start | **[VM]** `c7-copy-mapped-start` |
| Dotted share, started there | None needed | Grey window at every start | **[VM]** `c7-share-dotted-first`, `c7-share-ip`, `c7-mapped-drive-dotted` |
| Dotted share, listed by IT as Local intranet: started there, from the mapped drive, or copied | None | Nothing | **[VM]** with a registry value: `c7-share-dotted-intranet-policy`, `c7-mapped-intranet-policy`, `c7-copy-intranet-policy` |
| Edge, internal site, dotted | Internet | Edge's "not able to scan", then the blue window | Edge and mark **[VM]**; start **[inferred]** from `c3` |
| Edge, internal site listed as Local intranet | None | Edge's "not able to scan" still comes (the picture is partly covered); then nothing | **[VM]** `c6-edge-dotted-intranet-policy`; start **[inferred]** |
| Zip from browser, mail or chat, unpacked with File Explorer | Passed on to `bex.exe` **[EL]** | Blue window at every start | **[inferred]**, zip not tried |
| The same zip, unblocked before unpacking | None | Nothing | **[inferred]**, zip not tried |
| Mail or chat, the exe itself | Usually internet; many programs refuse an `.exe` | Blue window at every start | **[EL]**, not tried |
| USB stick | FAT32 cannot hold a mark **[EL]**, exFAT neither **[inferred]**. An NTFS stick keeps the mark the file had | Nothing if there is no mark | Not tried |
| Put on the PC by IT's distribution tool | None as a rule **[EL]** | Nothing | Not tried |

If the file on the share is itself marked, its copies can carry that mark along **[inferred]**. Unblock it first.

## 3. Remedies

### Recommended

| Remedy | Who | Exactly how | Costs | Weakens |
| --- | --- | --- | --- | --- |
| **Clean file on a share, short name** | Whoever hands out Bex | Unblock `bex.exe` (below), put it on the share, give colleagues read access only. They open `\\server\share` without dots, copy it to their own disk and start it there. Check: Properties of the copy shows no "Unblock" | Minutes | Nothing. Whoever can write to the share can replace the program |
| **Server and site as Local intranet** | IT | Policy below, value 1 | One policy | Every program from that server starts without this question, not only Bex |
| **Distribution by IT** | IT | An unmarked `bex.exe` to, for instance, `C:\Program Files\Bex\`, plus a Start menu shortcut | Packaging, again for each version | Nothing |
| **Unblock** | Each colleague | Right-click, Properties, tick Unblock, OK. A zip: before unpacking. Or `Unblock-File` in PowerShell **[VM]** (`c8-unblock-file`). The tick box itself was not tried **[MS]** | Half a minute per copy and version | Nothing. IT can hide the tick box (`HideZoneInfoOnProperties`) |

**The policy.** Computer (or User) Configuration, Administrative Templates, Windows Components, Internet Explorer, Internet Control Panel, Security Page, **"Site to Zone Assignment List"**, Enabled ([documentation](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-internetexplorer)) **[MS]**. It also governs File Explorer and Edge downloads, in spite of its name.

- One line for each address in use, each with the value `1`: `server`, `server.company.example`, `10.1.2.3`, `https://tools.company.example`. No path and no slash at the end **[MS]**.
- If the list exists already, add to it. A second policy object with its own list may replace the first **[inferred]**. Users cannot keep assignments of their own while it is on **[MS]**.
- Value 1, not 2 (Trusted sites): files from there can still be marked **[EL]**.
- Set it as a real group policy. In the VM the policy's own registry value (`ZoneMapKey`), written by hand, changed nothing; the `ZoneMap\Domains` value that the policy results in did the work **[VM]**. So the effect of the zone was seen, the group policy itself was not. That Eric Lawrence [gives this very recipe](https://textslashplain.com/2024/11/15/best-practices-for-smartscreen-apprep/) is the support for it **[EL]**.
- Copies already marked stay marked: copy again or unblock.
- Side effects: files from there carry no mark, so Office's Protected View, which depends on the mark, does not apply to them either; browsers may sign in to an intranet site automatically **[inferred]**. List single servers, never a whole domain.

**For Edge downloads in addition:** Administrative Templates, Microsoft Edge, SmartScreen settings, ["Force Microsoft Defender SmartScreen checks on downloads from trusted sources"](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/smartscreenfortrusteddownloadsenabled), **Disabled** (`HKLM\SOFTWARE\Policies\Microsoft\Edge`, `SmartScreenForTrustedDownloadsEnabled`, DWORD 0). Works only on PCs in a domain or managed ones **[MS]**. That it removes "not able to scan" is **[inferred]**; it was not tried. If Edge then still warns of the file type: [`ExemptFileTypeDownloadWarnings`](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/exemptfiletypedownloadwarnings) with `[{"file_extension":"exe","domains":["tools.company.example"]}]` **[MS]**.

### Works, but do not ask for it

| Remedy | Why not |
| --- | --- |
| SmartScreen off (`EnableSmartScreen` = 0) | Ended the question in the VM, for every program on the PC. According to **[EL]** the grey window then comes instead |
| ["Do not preserve zone information in file attachments"](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-attachmentmanager) (`SaveZoneInformation` = 1) | An Edge download got no mark **[VM]**, but neither does any other download, and Office's Protected View depends on the mark |
| "Inclusion list for low file types" with `.exe` (`LowRiskFileTypes`) | Every program from the internet counts as harmless **[MS]**. Not tried; its effect on SmartScreen is not documented |
| ["Do not apply the Mark of the Web tag to files copied from insecure sources"](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-windowsexplorer) (`DisableMotWOnInsecurePathCopy`) | For all shares instead of one, and security benchmarks ask for the opposite **[other]**. Not tried |
| Starting or copying Bex through a script | Avoids the check instead of answering it. Fine as IT's own distribution, not as advice to colleagues |

### Does not work

- Pressing Run **[VM]**.
- "Copy it to your own drive first", when the share is dotted: the copy gets the mark **[VM]**.
- Signing, for a PC without internet (section 4) **[VM]**.

### Bex removes its own mark: no

Technically one call, and `bex-platform` has it already (`zone.rs`, for "Unblock" in the properties of a file the person chose). Against doing it to `bex.exe` at the start:

- It cannot help the first time, because the question comes before Bex runs.
- Removing the mark is a known technique of malware ([MITRE T1553.005](https://attack.mitre.org/techniques/T1553/005/)). [Elastic ships a detection rule](https://www.elastic.co/guide/en/security/8.19/mark-of-the-web-removal-by-an-unusual-process.html) for a program that does it to an `.exe`, and unsigned Bex would match **[other]**. An alarm at the security department costs more than the question.
- A company that hides "Unblock" has decided that people may not do this. Bex would go around it.

Possible instead: Bex sees its own mark and shows a line in Settings, About, with a button that opens the Properties of `bex.exe`. The person decides, and IT's policy holds. Reading the mark must not happen on the main thread.

## 4. Code signing

We have no certificate today. Signing proves a name and that nobody changed the file. It does not remove the mark and does not say that the file is harmless.

### Certificate of the company's own authority (AD CS)

| Case | Result |
| --- | --- |
| Marked, offline, issuer trusted by the PC | The same blue window with Run and Don't Run; "Publisher: Warn Test Company" instead of "Unknown Publisher" **[VM]** (`c9-signed-unreachable`) |
| Marked, offline, issuer not trusted | "Unknown Publisher", as if unsigned **[VM]** |
| Started from a dotted share | The grey window, unchanged, no name **[VM]** (`c9-signed-share-dotted`) |
| Signer also in the user's Trusted Publishers | No difference in either window **[VM]** (`c9-trustedpublisher-unreachable`, `c9-trustedpublisher-share-dotted`) |
| Signer in the **machine's** Trusted Publishers, where a group policy puts it | Not tried: Windows refused it in the VM. Forums say that it ends the grey window; no Microsoft page promises it for a marked `.exe` |
| Smart App Control, PCs outside the company | No use **[MS]** |

Removes offline: **neither window.** Costs no money, but IT has to issue it and somebody signs each version. Its real worth is a company that allows programs by publisher (AppLocker, App Control): then IT needs one rule instead of one hash per version **[inferred]**. The key should stay with IT.

### Certificate of a public authority

Not tried. Offline, SmartScreen cannot ask for the reputation that such a certificate earns, so the same blue window with a name is to be expected **[inferred]**, as with the trusted test certificate. Online:

- SmartScreen and Edge judge by reputation of the file and of the signer. Unsigned, [each version starts at zero](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation); with one steady signer, reputation carries over. No threshold is given; Microsoft speaks of weeks and hundreds of installs **[MS]**.
- **EV certificates no longer pass SmartScreen at once** **[MS]**. Do not pay for one.
- Smart App Control accepts a valid public signature **[MS]**.
- An isolated PC may lack a newer root certificate, and would then not show the name until IT installs the root **[inferred]**.

Since June 2023 the key must be in certified hardware or a cloud service, and certificates issued since March 2026 last at most 460 days ([CA/Browser Forum](https://cabforum.org/working-groups/code-signing/requirements)). Sign with a time stamp, never change the file afterwards, compute the checksums after signing, and keep the name in the certificate the same.

| Offer (read on 2026-12-25, tax may be added) | Price | Condition |
| --- | --- | --- |
| [SignPath Foundation](https://signpath.org) | Free | Open source with a licence approved by the OSI, traceable build. The certificate names SignPath Foundation |
| Certum Open Source, cloud | 49 euros | Open source project |
| [Microsoft Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart) | 9.99 dollars a month | Public Trust: organisations in the US, Canada, the EU, the UK, Australia, New Zealand, Japan, South Korea, Singapore, Switzerland, Norway and Israel; private persons only in the US and Canada **[MS]**. Another Microsoft page lists fewer countries |
| Certum Standard, cloud | from 209 euros | |
| SSL.com OV | 129 dollars a year, plus a key store (cloud from 20 dollars a month, or a token for 379) | |
| Sectigo OV | from about 536 dollars a year, on a five-year purchase | |

The two offers for open source need a licence for Bex first: the repository has no `LICENSE` file for Bex itself.

The Microsoft Store signs MSIX packages free of charge **[MS]**, but does not help a PC without internet, and packaging would limit what a file explorer may do **[inferred]**.

## 5. Not seen

Most useful first:

1. A real company network: a file server in a domain by its short name, and the real group policy.
2. The zip: does File Explorer pass the mark on, and is an unblocked zip clean? Bex is published as a zip.
3. The Unblock tick box in Properties (only `Unblock-File` was run).
4. An Edge download finished with Keep and then started; the two Edge policies; other browsers.
5. Windows 10, all of it. Only for Windows 11 is it described that SmartScreen removes the mark after a check.
6. A company's or a public certificate; the signer in the machine's Trusted Publishers; a signed copy online.
7. Mail, chat, USB stick, IT's distribution tools, `LowRiskFileTypes`.
8. A second start in the cases that asked nothing the first time.
