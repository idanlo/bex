# The question Windows asks when Bex starts, and how to end it

State of 25 December 2026, for `bex.exe` 0.1.3: one unsigned x86-64 file, used on PCs that have no internet.

The case this note is about: colleagues download `bex.exe` with Edge from an internal web page. When they start it, a
blue window asks whether they want to run it.

**In short**

1. Windows asks because Edge puts a hidden mark "from the internet" on the file. Pressing **Run** does not remove the
   mark, so the question comes at every start.
2. IT can end it for everybody by naming the page's address in the group policy "Site to Zone Assignment List" with the
   value `1` (Local intranet). Files downloaded after that carry no mark, and Bex starts without a question.
3. One person can do the same for themselves in Internet Options, or tick **Unblock** once for each downloaded copy.
4. Edge has a message of its own when `bex.exe` is downloaded. The setting does not end that one. In our tests it did not
   come for the zip that holds the same `bex.exe`.
5. So the smoothest way we saw is both together: the page offers the zip, and IT sets the policy. Then neither Edge nor
   Windows said anything. Without IT the zip works too, if each person unblocks it **before** unpacking it.
6. The mark also costs time. On a PC whose network swallows what is sent to Microsoft, the first double-click on a marked
   `bex.exe` took 80 seconds until Bex was there, and the second 47. Section 11 has every measurement, and what ends the
   waits. It was measured later than the rest of this note, with version 0.1.5.

## What this rests on

Three kinds of statement are kept apart below: what somebody **saw**, what is **documented**, and what is **our
conclusion** and was not tried.

Seen, in three runs in the night of 25 December 2026:

- **The first run** (one test PC) put the mark on files by hand and tried shares, signatures and several settings.
- **The second run** (two test PCs) did the whole case with Edge: an internal-style page at
  `http://files.corp.example:8088/`, later also `https://files.corp.example:8443/`, then the real group policy.
- **The third run** (two test PCs) tried what was still open: the zip, IP addresses, names without dots on a PC set the way
  Windows ships it, the policy for users, and more starts for Trusted sites and for the setting made by hand.

All test PCs were virtual machines with copies of one Windows 11 Pro 24H2 (build 26100.4349, ARM64, Edge 159), outside a
company domain. Each served the web page and the share itself. "Without internet" means that firewall rules stopped
`smartscreen.exe` and Edge from reaching Microsoft. Where nothing else is said, a thing was seen once.

**Nothing was seen on Windows 10, on an Intel PC, on a PC in a company domain, or with a web server or file server on
another computer.**

Two properties of the test PCs matter for reading the results:

- Smart App Control, a protection of Windows 11, was in evaluation mode (on one of the PCs this was not read).
- In Internet Options, "Automatically detect intranet network" had been switched off for the user, and the three boxes
  below it were ticked (`AutoDetect` = 0, `IntranetName` = 1, `UNCAsIntranet` = 1). Windows ships with the detection
  switched on. Names without dots depend on this setting. We expect that a listed address does not, but nobody has tried
  it: going by the saved settings, every success with Local intranet was seen with the detection off. The third run
  switched the detection on only for the names without dots.

Documented: Microsoft's pages, and the [blog of Eric Lawrence](https://textslashplain.com/2024/11/15/best-practices-for-smartscreen-apprep/),
who works on Edge and Defender at Microsoft. The blog is first-hand, but not official documentation.

Names such as `03-owner-edge-list-unreachable.jpg` are pictures. They are not in the repository. Those that begin with
a number are in `shots/warning-page` of the project's cache folder, those that begin with `c` in `shots/warning`, and
those written as `open/...` in `shots/warning-open` (third run).

## 1. What happens on a PC without internet

Seen in the second run, over http:

1. **The download.** Edge's list says "Microsoft Defender SmartScreen was not able to scan bex.exe. You shouldn't keep
   it unless you're sure it's safe." The person chooses **...**, then **Keep**. That finishes the download, without a
   second question (`03-owner-edge-list-unreachable.jpg`).
2. **The mark.** The file has a hidden part named `Zone.Identifier` with `ZoneId=3`, which means internet, and the
   address of the page.
3. **The blue window**, word for word (`04-owner-blue-dialog.jpg`):

   > **SmartScreen can't be reached right now**
   >
   > Check your Internet connection. Microsoft Defender SmartScreen is unreachable and can't help you decide if this app
   > is ok to run.
   >
   > Publisher: Unknown Publisher\
   > File Type: .exe\
   > App: bex.exe
   >
   > **Run** / **Don't Run**

4. **After Run.** Bex starts, and the mark stays on the file. The second and the third start asked again
   (`05-owner-second-start-asks-again.jpg`). The first run saw the same at two starts (`c3-first.png`, `c3-second.png`),
   and so did the third with a `bex.exe` from the zip (section 2).

Why the page counts as the internet: documented by Microsoft as [the dot rule](https://learn.microsoft.com/en-us/archive/blogs/ieinternals/the-intranet-zone).
An address with dots in its name, or an IP address, counts as the internet until somebody says otherwise, also when the
server stands in the same building. A name without dots is no sure way around it: see section 4.

## 2. What ends the blue window

### For everybody: the group policy

Computer Configuration, Administrative Templates, Windows Components, Internet Explorer, Internet Control Panel,
Security Page, **"Site to Zone Assignment List"**, Enabled. (In the editor for a domain the step "Policies" comes after
"Computer Configuration".) Add the page's address with the value `1`, Local intranet
([Microsoft's description](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-internetexplorer)).
In spite of its name it also governs Edge downloads and File Explorer.

Seen in the second run, with the policy `http://files.corp.example` = `1`: the freshly downloaded file had no mark, and
it started three times without a question (`09-cure-third-start-no-question.jpg`). The policy was written as local group
policy files and brought in by `gpupdate`. It was not set in a domain or in the Group Policy editor.

How to write the address:

| Entry | Covers | How we know |
| --- | --- | --- |
| `http://files.corp.example` or `https://files.corp.example` | Only that kind of address | Documented; Windows gave the same answer when asked for the zone. The http form was seen through download and start |
| `files.corp.example` | Every kind of address with that name: http, https and file shares | Documented; Windows gave that answer for http and https when asked for the zone. Seen over http through download and two starts, in the third run. In the first run a zone entry for the name also ended the question for the share |
| `*.corp.example` | `corp.example` and every name below it, which is wider than needed | Windows was asked for the zone |
| `192.0.2.10`, an IP address | The web page and the file share at that address | Seen in the third run through download, share and copy, see below |
| `http://192.0.2.10` or `file://192.0.2.10` | Only the web page, or only the share | Windows was asked for the zone |
| `192.0.2.1-192.0.2.254` or `192.0.2.*` | Page and share at every address in the range, which is wider than needed | Windows was asked for the zone |

No port number (the page ran on port 8088, the entry had none), no path, and no slash at the end. If people open the page
only by https, the entry with `https://` is the narrow one and is enough.

- **A page opened by its IP address.** Seen in the third run, with the real policy and the bare address = `1`: no mark on
  the download, and two starts without a question (`open/12-ip-policy-edge-open-file-nothing.jpg`,
  `open/13-ip-policy-second-start-nothing.jpg`). Section 4 has the same for a share.
- **For chosen users instead of PCs:** the same policy exists under User Configuration. Seen in the third run, with
  `files.corp.example` = `1`: no mark, and two starts without a question (`open/30-user-policy-first-start-nothing.jpg`,
  `open/31-user-policy-second-start-nothing.jpg`).
- **Trusted sites (value `2`)** also ended the blue window: three starts over http in the third run
  (`open/25-trusted-policy-first-start-nothing.jpg` to `open/27-trusted-policy-third-start-nothing.jpg`) and one over https
  in the second (`12-https-trusted-started.jpg`). The file keeps a mark, with `ZoneId=2` instead of 3, but Windows does not
  ask because of it. Section 6 says when to prefer it.
- While the policy is on, users cannot assign sites themselves (documented). If the company already uses the list, add to
  it. That a second policy object with a list of its own may replace the first is our conclusion. If the list is new for the
  company, sites that people added to a zone themselves may stop counting; we have no source for that and have not tried it.

### What must happen afterwards

1. The policy has to reach the PC: at the next policy update, or with `gpupdate`.
2. Close all Edge windows and open Edge again. In the second and third run, all downloads that the setting left without a
   mark were made after a restart. Whether it is really needed we do not know: the one download made without it was not
   kept, and Edge's message looks the same either way (`07-policy-set-edge-not-restarted.jpg`,
   `08-policy-intranet-edge-restarted-still-complains.jpg`). No sign-out was needed.
3. Copies downloaded earlier keep their mark and keep asking (`10-old-copy-still-asks.jpg`). Download them again, or
   unblock them.

For a share it was enough to open a new File Explorer window (seen once, in the third run).

### Together with the policy: offer the zip

Bex is published as a zip too, with `bex.exe`, a README and the notices. Seen in the third run, without internet:

- **Edge said nothing about the zip.** It offered "Open file" at once, in all three downloads. About `bex.exe`, from the
  same page in the same minute, it said that it was not able to scan it (`open/01-zip-edge-download-no-message.jpg`,
  `open/02-exe-same-moment-edge-message.jpg`).
- **With the policy** (User Configuration, `files.corp.example` = `1`) neither the zip nor the unpacked files had a mark.
  After "Extract All" Bex started twice without a question (`open/32-policy-and-zip-edge-nothing.jpg` to
  `open/34-policy-and-zip-second-start-nothing.jpg`). From the click on the page to the running Bex nobody was asked
  anything. This was done once, and not with the policy under Computer Configuration.
- **Without the policy** the zip is marked, and File Explorer's "Extract All" passes the mark on to all three files. The
  blue window came at both starts, also after Run (`open/03-zip-extractall-first-start-blue.jpg`,
  `open/04-zip-extractall-second-start-blue.jpg`). So the zip has to be unblocked first, as described below.

Bex itself passes the mark on as well when it unpacks a marked zip. PowerShell's `Expand-Archive` and Windows' `tar` left no
mark, but that goes around the check, so it is not advice for colleagues. Only the marks were read in these cases; nothing
was started.

### For one person, without IT: the same setting by hand

Press Start, type "Internet Options", open it, then Security, Local intranet, Sites, Advanced. Type the page's address,
press Add, then Close, OK, OK. Close all Edge windows, open Edge again and download again.

Seen for `http://files.corp.example` in the third run: no mark, and three starts without a question
(`open/35-by-hand-intranet-list.jpg`, `open/37-by-hand-first-start-nothing.jpg` to
`open/39-by-hand-third-start-nothing.jpg`). The second run saw the same for `https://files.corp.example` with one start
(`13-internet-options-by-hand.jpg`, `16-by-hand-started-no-dialog.jpg`).

For an address with http://, or for a share, the box "Require server verification (https:) for all sites in this zone" must
not be ticked (documented). If the lists cannot be changed, IT manages them.

### For one copy: Unblock

Right-click `bex.exe`, Properties, tick **Unblock** at the bottom of the General page, OK. Seen in the second run: the
mark was gone, and the next start did not ask (`06-properties-unblock.jpg`, `06b-after-unblock-no-question.jpg`). The
first run saw the same with PowerShell's `Unblock-File` (`c8-unblock-file.png`). It is needed once for each copy and each
new version.

**A zip is unblocked in the same way, before it is unpacked.** Seen in the third run: after that neither the zip nor the
three files from "Extract All" had a mark, and Bex started twice without a question
(`open/05-zip-properties-unblock-ticked.jpg` to `open/07-zip-unblocked-second-start-nothing.jpg`). Whoever has unpacked it
already can unblock `bex.exe` itself.

If there is no "Unblock", the file is normally clean. A company can hide it, though, with the policy
["Hide mechanisms to remove zone information"](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-attachmentmanager)
(documented). If Windows still asks for a copy on the PC's own disk, ask IT.

### Without any of this: IT distributes the program

IT puts an unmarked `bex.exe` on the PCs with its own tool, for example into `C:\Program Files\Bex\`, with a Start menu
shortcut. Eric Lawrence writes that most such tools do not lead to SmartScreen checks. Not tried.

### Steps to give to a colleague

**From the web page, if it offers the zip**

1. Download the zip with Edge.
2. Open the folder with the download. Right-click the zip, choose **Properties**, tick **Unblock** at the bottom and press
   **OK**. Do this before you unpack it. If there is no "Unblock", the zip is normally clean.
3. Right-click the zip and choose **Extract All**.
4. Double-click `bex.exe` in the new folder. You can move it to another folder on your own disk first.

**From the web page, if it offers `bex.exe` itself**

1. Download `bex.exe` with Edge. If Edge says "Microsoft Defender SmartScreen was not able to scan bex.exe", move the
   mouse over that message, click the three dots, then **Keep**.
2. Open the folder with the download. Right-click `bex.exe`, choose **Properties**, tick **Unblock** at the bottom and press
   **OK**. If there is no "Unblock", the file is normally clean.
3. Double-click `bex.exe`. You can move it to another folder on your own disk first.

**From a network drive or share**

1. Copy `bex.exe` to your own disk first, for example to the desktop or `C:\Tools`.
2. Right-click **that copy**, choose **Properties**, tick **Unblock** if it is there, and press **OK**.
3. Start that copy, never the one on the network drive.

**In all cases**

- Do this again for each new version.
- If you have already unpacked a zip without unblocking it, unblock the unpacked `bex.exe` in the same way.
- If Windows still asks when you start the copy on your own disk, and there is no "Unblock", your IT department has probably
  hidden it. Ask them.
- When IT has added the page to the "Local intranet" zone, close all Edge windows, open Edge again and download Bex again.
  You then no longer need "Unblock". If the page offers `bex.exe` itself, Edge's message still comes.

## 3. What the setting does not cover

**Edge's own message about `bex.exe`.** "Was not able to scan" came for `bex.exe` in every case without internet: with the
site in the internet zone, in Local intranet and in Trusted sites, set by policy or by hand, by name or by IP address, over
http and https (`08-policy-intranet-edge-restarted-still-complains.jpg`, `15-by-hand-edge-still-complains.jpg`,
`open/11-ip-policy-edge-still-complains.jpg`, `open/24-trusted-policy-edge-still-complains.jpg`). The person chooses
**...**, then **Keep**, once for each download. It did not come for the zip, with or without the policy (section 2), so
offering the zip is the one way we have seen to avoid it.

Edge has policies for this. **We have not seen any of them work.**

| Edge policy | Meant for | What we know |
| --- | --- | --- |
| [`SmartScreenForTrustedDownloadsEnabled`](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/smartscreenfortrusteddownloadsenabled) = 0; in the editor "Force Microsoft Defender SmartScreen checks on downloads from trusted sources", Disabled | No check for downloads from this PC, the intranet and Trusted sites | It is wider than our request: it holds for every intranet and Trusted site, not only for the named page (documented). Eric Lawrence recommends it together with the zone list. Microsoft: only on PCs in a domain or managed ones. On the test PC Edge ignored it |
| [`SmartScreenAllowListDomains`](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/smartscreenallowlistdomains), entry `1` = the site's name | No SmartScreen check for the named sites, and none for phishing pages there either | The same condition, and also ignored on the test PC. Ignored too where the company uses Defender for Endpoint (documented) |
| [`ExemptFileTypeDownloadWarnings`](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/exemptfiletypedownloadwarnings) = `[{"file_extension":"exe","domains":["tools.company.local"]}]` | A different message, that this type of file could harm the device, if it comes once the check is off | Documented, not tried. It does not stop SmartScreen's own warnings |

For the first two, the page `edge://policy` said "Error, Ignored" (`14-edge-policies-ignored-outside-a-domain.jpg`). IT can
look there on a company PC. The policies need Edge's policy templates.

**A rule that allows only approved programs** (AppLocker, App Control, Smart App Control). That is a block and not a
question, and only IT can allow Bex there.

## 4. Other ways of getting the file

On a PC without internet, with nothing set by IT. "Marked" means that the blue window comes at every start until the copy
is unblocked.

| Way | What happens | How we know |
| --- | --- | --- |
| Web page whose name has no dots, such as `http://bexfiles/` | **It depends on the PC's intranet settings.** With the automatic detection on, as Windows ships: Edge's message, a mark, and the blue window at both starts. With the detection off and the boxes below it ticked: Edge's message, no mark, one start without a question | Seen in the third run (`open/21-name-without-dots-detect-edge.jpg` to `open/23-name-without-dots-detect-second-start-blue.jpg`) and in the second (`17-name-without-dots-edge.jpg`) |
| Share by its short name, `\\server\share`, started there | The same: with the detection on, the grey window described below at every start. With it off, no question | Seen at three starts in the third run (`open/18-short-name-share-detect-first-start-asks.jpg`, `open/19-short-name-share-detect-second-start-asks.jpg`) and at one in the first (`c7-share-computername.png`). The name was the PC's own |
| The same, copied to the disk with File Explorer | With the detection on, **the copy is marked** and brings the blue window. With it off, no mark | Seen in the third run (`open/20-short-name-copy-detect-blue.jpg`). In the first run the missing mark was seen, the copy was not started |
| Share by a name with dots, `\\files.company.local\share`, started there | The grey window "Open File - Security Warning" at every start, although the file has no mark | Seen at two starts (`c7-share-dotted-first.png`, `c7-share-dotted-second.png`) |
| Share by IP address, started there | The same grey window | Seen in the first run (`c7-share-ip.png`) and in the third (`open/10-share-by-ip-no-policy-asks.jpg`), one start each |
| Drive letter mapped to a name with dots, started there | The same grey window | Seen once (`c7-mapped-drive-dotted.png`) |
| Copied with File Explorer from any of these three | **The copy is marked**, although the original is not | Marks seen for all three; the copy from the mapped drive was started and showed the blue window (`c7-copy-mapped-start.png`). File Explorer does this [since summer 2024](https://textslashplain.com/2016/04/04/downloads-and-the-mark-of-the-web/), says the blog |
| USB stick | A stick formatted with FAT32 cannot hold a mark (documented on the blog); an NTFS stick keeps the one the file had. Unblock the file before copying it | Not tried |
| Mail or chat | Usually marked. Many mail and chat programs refuse an `.exe`. Send the address of the page or share instead | The mark is documented on the blog; the refusing is our own knowledge. Neither was tried |
| Zip, unpacked with File Explorer | File Explorer passes the zip's mark on to `bex.exe`. Unblock the zip before unpacking it, then nothing asks | Both seen in the third run, two starts each (section 2) |

The grey window says: "We can't verify who created this file. Are you sure you want to run this file?" and "This file is
in a location outside your local network." Its buttons are **Run** and **Cancel**. It has no box to stop it from asking.

**The short name is not safe on every PC.** Microsoft documents that it counts as intranet by default only on PCs in a
domain, or with a network connection that the company manages
([the intranet zone](https://learn.microsoft.com/en-us/archive/blogs/ieinternals/the-intranet-zone)). The third run saw the
other side: on a test PC outside a domain, on a network of the type Public, with "Automatically detect intranet network"
ticked (`open/17-detect-intranet-ticked.jpg`), the short name counted as the internet. The first run saw no question
because that detection had been switched off on its PC. Nobody has seen a PC in a domain. To know what a PC does, copy the
file once with File Explorer and look: is there an "Unblock" in the copy's Properties? The reliable way is that IT lists the
exact name or address.

**The same policy helps for a share.** The `bex.exe` on the share must be unmarked itself: right-click it, Properties, tick
Unblock before you put it there. The policy adds no mark, but it does not remove one either. What was seen:

- **By IP address**, third run, with the real policy and the bare address = `1`: no question at two starts from the share,
  and a File Explorer copy had no mark and started without a question (`open/14-ip-policy-share-first-start-nothing.jpg` to
  `open/16-ip-policy-copy-start-nothing.jpg`). The address was the PC's own, but not 127.0.0.1.
- **By a name with dots**, first run: no question from the share, from the mapped drive or for a File Explorer copy, one
  start each (`c7-share-dotted-intranet-policy.png`, `c7-mapped-intranet-policy.png`, `c7-copy-intranet-policy.png`). There
  the zone was written straight into `ZoneMap\Domains` in the registry, which is what the real policy results in.

List the name exactly as people type it or as the mapped drive shows it. A DFS name such as `\\company.local\files` is a
name of its own, so the name of the server behind it is probably not enough (our conclusion).

**For a share, prefer the name to the IP address.** [Microsoft's page KB 303650](https://support.microsoft.com/kb/303650)
says that listing an IP address has no effect for a share opened by that address, and asks for the server's short (NetBIOS)
name in that case. For names with dots it recommends listing them. The page names both "Supported versions of Windows
Client" and "Windows 10 - all editions", so it covers Windows 11 too. We saw the opposite on one Windows 11 24H2 test PC
that opened its own address. Nobody has tried it on Windows 10.

## 5. What does not help

- **Pressing Run.** Both windows came again at the next start (seen, sections 1 and 4).
- **Copying Bex to the PC's own disk with File Explorer, from a share that counts as the internet.** The copy gets the mark
  (seen). A copy by PowerShell's `Copy-Item` got none, but that goes around the check, so it is not advice for colleagues.
- **Packing Bex into a zip, without unblocking the zip.** The mark goes from the zip to `bex.exe` (seen). The zip avoids
  Edge's message, not the blue window.
- **Unblocking the file on such a share first.** The copy is marked anew. Copy first, then unblock the copy.
- **Writing the policy's registry value `ZoneMapKey` with a script.** The first two runs saw no effect. The second tried seven
  spellings, and for one of them also `gpupdate /force`. It has to be a real group policy, which Windows turns into entries
  under `ZoneMap\Domains`.
- **Signing, as far as it was tried.** The first run signed a copy with a test certificate that the PC trusted. Without
  internet the same blue window came, only with the signer's name in place of "Unknown Publisher"
  (`c9-signed-unreachable.png`). The grey window for a share did not change and named nobody (`c9-signed-share-dotted.png`).
  Adding the signer to the user's Trusted Publishers changed neither. Not tried: the signer in the machine's Trusted
  Publishers, which only IT can fill, and certificates of a real company or public authority.

### Where the test PCs did not behave as documented

| Case | Documented on the blog | Seen |
| --- | --- | --- |
| With internet, marked, unsigned, unknown file | The blue window "Windows protected your PC", with **More info** and **Run anyway** | No window, in the first two runs, even for a copy with changed bytes that Microsoft cannot have known (`c2-changed-bytes-first.png`, `18-control-with-internet-no-dialog.jpg`). The mark stayed. Edge did object at the download: "bex.exe isn't commonly downloaded. Make sure you trust bex.exe before you open it.", then Keep, then Keep anyway (`01-edge-with-internet.jpg`) |
| SmartScreen switched off, marked file on the disk | The older window "Open File - Security Warning" takes over | No window in four tries (`c4-first.png`, `c4-policy-off-explorer-restarted.png`, `c4-setting-off.png`) |

We do not know why. Smart App Control in evaluation mode may be the reason. The blog says that SmartScreen's check of
programs is off while Smart App Control is *enabled*; about evaluation mode we found nothing. Microsoft says that Smart App
Control is off on [PCs in enterprise management](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/smart-app-control).
So expect the documented behaviour on company PCs, not that of the test PCs.

## 6. What the setting weakens

For the one named site or server, and for **every** file on it, not only Bex:

- **Programs** from there start without this question. Whoever can put a file there can get it started on colleagues' PCs
  without a warning from Windows.
- **Office's Protected View** goes by the same mark, so files from there do not open in it for that reason.
- **Office's block on macros** goes by it too. Microsoft documents that macros are blocked in files with the internet mark,
  and in files on a share that is neither in Local intranet nor in Trusted sites. For a listed site or server that default
  block no longer applies, with the value `1` or `2`. Microsoft
  [recommends](https://learn.microsoft.com/en-us/microsoft-365-apps/security/internet-macros-blocked) a place that already
  counts as intranet over adding new ones, and Trusted sites over Local intranet in general.
- **Automatic sign-in.** Windows signs in by itself to sites in Local intranet. The test PC had that default; a sign-in was
  not tried. IT that does not want this for the page can use Trusted sites, value `2`.

So only trusted people should be able to publish there, and the list should name one address and not a whole domain.
With this setting alone, SmartScreen stays on for everything else, and the antivirus is unchanged. That is no longer true if
IT also sets the Edge policy `SmartScreenForTrustedDownloadsEnabled` = 0 (section 3): by Microsoft's page Edge then no longer
checks the reputation of downloads from any intranet or Trusted site. With the zip there is no need to ask for it.

Other settings are wider, and we do not ask for them:

| Setting | Why not |
| --- | --- |
| SmartScreen off (`EnableSmartScreen` = 0) | Takes the check away for every program. By the blog, the older window then comes instead |
| "Do not preserve zone information in file attachments" (`SaveZoneInformation` = 1) | No download on the PC is marked any more. Reported by the first run: an Edge download got no mark. The picture (`c10-savezone-policy.png`) does not show it, and the file was not started |
| "Inclusion list for low file types" with `.exe` (`LowRiskFileTypes`) | Every program from the internet counts as harmless. Not tried |
| "Do not apply the Mark of the Web tag to files copied from insecure sources" (`DisableMotWOnInsecurePathCopy`) | Applies to all shares instead of one. Not tried |

## 7. Mail for IT

**For the owner, before sending**

- This mail is for a page that offers the zip, which we recommend. If the page offers `bex.exe` itself, make the changes listed after the mail.
- Start a downloaded `bex.exe` twice on one company PC, without unblocking it, and press Run the first time. Compare the words of the window with the first paragraph. If they differ, or if the window does not come back, change that paragraph first. Nobody has compared them on a company PC yet.
- Replace [PAGE ADDRESS] and [tools.company.local] everywhere and remove the brackets.

**The mail**

> Subject: Please add our internal download page to the "Local intranet" zone
>
> Hello,
>
> Colleagues download an internal program, Bex, as a zip file from [PAGE ADDRESS]. It is a file explorer: one program file, bex.exe, no installer, no administrator rights, not signed. Our PCs cannot reach Microsoft, and Windows shows a blue window when the downloaded program is started. In our test on Windows 11 without internet it said "SmartScreen can't be reached right now" and came at every start, also after Run.
>
> **1. The setting we ask for**
>
> Computer Configuration › Policies › Administrative Templates › Windows Components › Internet Explorer › Internet Control Panel › Security Page › "Site to Zone Assignment List" › Enabled (without "Policies" in the local editor).
>
> Add: [tools.company.local] = 1 (Local intranet)
>
> - Write the name exactly as people open it, one line for each name in use, with no port number, no path and no slash at the end.
> - Without http:// or https:// the entry covers every kind of access to that name, also file shares on the same server. If people open the page only by https, please write https://[tools.company.local] instead; that is narrower.
> - If people open the page by its IP address, list the address in the same way. That worked for a web page in our test on Windows 11.
> - The same policy under User Configuration worked in our test too, if you prefer to set it for certain users instead of PCs.
> - Please set it as a real Group Policy. Writing the ZoneMapKey registry value directly had no effect in our test.
> - If you already use this list, please add to it. While it is on, users cannot assign sites to zones themselves. If the list is new for you, check first whether people have added sites to a zone themselves: those entries may stop counting. We have not tried this.
> - Afterwards people should close all Edge windows, open Edge again and download Bex again. Copies downloaded earlier keep asking until they are replaced or unblocked in Properties.
> - Value 2 (Trusted sites) also ended the blue window in our test, for bex.exe itself. It should avoid the automatic sign-in described below, and Microsoft recommends it over Local intranet in general. We have not tried it with the zip.
>
> **2. Edge's own message at the download**
>
> Edge has a message of its own about .exe files. It did not come for the zip in our tests, so we ask for no Edge policy.
>
> **What changes**
>
> - Files downloaded from that one site, not only Bex, no longer get the "from the internet" mark. Windows does not ask at their start, Office does not open them in Protected View because of the mark, and Office's block on macros from the internet does not apply to them. With value 2 the files keep a mark that says "Trusted sites"; Windows did not ask because of it in our test, and the macro block does not apply either. If the entry has no http:// or https://, the same goes for files from shares on that server.
> - With value 1, Windows may also sign in to that site automatically with the user's account.
> - So please make sure that only trusted people can publish on that page.
> - With this setting alone, SmartScreen stays on for everything else, and antivirus is unchanged.
>
> **Alternative**
>
> Distribute bex.exe with your software deployment tool. The source file must not carry the internet mark (Properties, Unblock). Then the setting should not be needed; we have not tried it. I can send you the file and its SHA-256.
>
> **How far we tested**
>
> Windows 11 24H2 only, on test PCs outside a domain, with "Automatically detect intranet network" switched off. The policy under Computer Configuration was tried with bex.exe itself. The zip was tried once together with the policy, under User Configuration: Edge showed no message, and Bex started twice without a question. We have not tested Windows 10 or a PC in a domain, so please try one PC of each kind first.
>
> Thank you

**If the page offers `bex.exe` itself, change this**

1. The first two sentences become: "Colleagues download an internal program, bex.exe, from [PAGE ADDRESS]. It is a file explorer: one file, no installer, no administrator rights, not signed."
2. The text of section 2 becomes: "Edge also says 'Microsoft Defender SmartScreen was not able to scan bex.exe', and people must choose … › Keep once for each download. The setting in section 1 does not end that. If you want to end it too, the Edge policy meant for it is Microsoft Edge › SmartScreen settings › 'Force Microsoft Defender SmartScreen checks on downloads from trusted sources' › Disabled (SmartScreenForTrustedDownloadsEnabled = 0). We have not seen it work: it needs the Microsoft Edge policy templates and a PC that is in a domain or managed, and our test PC was neither. The page edge://policy shows whether Edge accepted it; on our test PC it said 'Error, Ignored'. SmartScreenAllowListDomains is limited to the site you name, but it also ends the check for phishing pages there. It has the same condition, was ignored on our test PC too, and by Microsoft's page is ignored where Defender for Endpoint is in use. If Edge then warns about the file type .exe, ExemptFileTypeDownloadWarnings is meant for that; we have not tried it. Example: [{"file_extension":"exe","domains":["tools.company.local"]}]."
3. The last point of "What changes" becomes: "With the setting in section 1 alone, SmartScreen stays on for everything else, and antivirus is unchanged. The Edge policy SmartScreenForTrustedDownloadsEnabled = 0 in section 2 is wider: Edge then no longer checks the reputation of downloads from any intranet or Trusted site, not only from our page."
4. Leave out the two sentences about trying the zip: the last one of the point about value 2, and the one in "How far we tested".

**If the first version of this mail was already sent**

It offered the Edge policy of point 2 and still said that SmartScreen stays on for everything else. Send this after it:

> One correction to my mail about the "Local intranet" zone: "SmartScreen stays on for everything else" is true only for the setting in section 1. The Edge policy in section 2 (SmartScreenForTrustedDownloadsEnabled = 0) is wider, because Edge then no longer checks the reputation of downloads from any intranet or Trusted site, so please leave it out; the setting in section 1 does not need it.

### Shorter variant: we give Bex out from a file share

For the owner: unblock the `bex.exe` on the share before you send this (right-click, Properties, Unblock). Start it twice from
the share on one company PC and compare what Windows does with the first paragraph. Replace the two names in square brackets
and remove the brackets.

> Subject: Please add our file server to the "Local intranet" zone
>
> Hello,
>
> Colleagues copy an internal program, bex.exe (a file explorer; one file, no installer, no administrator rights, not signed), from our file share `[\\files.company.local\tools]`. Windows treats a server name with dots, or an IP address, as the internet. In our test on Windows 11 it asked at every start from the share, and File Explorer marked the copies as "from the internet". Without internet, Windows asks at every start of a marked copy too.
>
> **The setting we ask for**
> Computer Configuration › Policies › Administrative Templates › Windows Components › Internet Explorer › Internet Control Panel › Security Page › "Site to Zone Assignment List" › Enabled (without "Policies" in the local editor).
>
> Add: `[files.company.local]` = `1` (Local intranet)
>
> - Write the name exactly as people type it, or as the mapped drive shows it, without backslashes and without the share. If we open the share through a DFS name such as `\\company.local\files`, the name of the server behind it is probably not enough. Listing company.local may cover more machines than this one, so please decide whether listing the servers one by one is the better way.
> - If people open the server by its IP address, please give them its name instead and list that name. Microsoft's page KB 303650 says that a listed IP address has no effect for file shares. In our test on one Windows 11 PC it did work, without file:// or http:// in front, so you can try it.
> - The server's short name (no dots) counts as intranet by itself only on some PCs: by Microsoft's description on PCs in a domain or on a network that the company manages. On our test PC outside a domain it counted as the internet, and Windows asked. If it already counts as intranet on our PCs, nothing has to change for people who use it.
> - Please set it as a real Group Policy, and add to the list if you already use it. If the list is new for you, check first whether people have added sites to a zone themselves: those entries may stop counting. We have not tried this.
> - Copies made earlier keep asking until they are copied again or unblocked in Properties.
>
> **What changes**
> The bex.exe on the share must be unmarked itself (Properties, Unblock); we take care of that. Files copied from that server, not only bex.exe, no longer get the mark, and programs started directly from it no longer bring the question. Office does not open these files in Protected View because of the mark, and Office's block on macros from the internet does not apply to them. Windows may sign in to that server automatically. So please make sure only trusted people can write there. SmartScreen stays on for everything else, and antivirus is unchanged.
>
> **How far we tested**
> Windows 11 24H2 only, on test PCs outside a domain, with a share on the same PC. We saw the real Group Policy work for a share opened by IP address. For a server name with dots we wrote the zone into the registry instead. "Automatically detect intranet network" was switched off on these PCs, except when we tried the short name. We have not tested Windows 10 or a PC in a domain, so please try one PC of each kind first.
>
> Thank you

## 8. What we could change in Bex

None of this is written. The first question on a new PC comes before Bex runs, so no code in Bex can prevent it.

| Change | What it would bring | What it needs from the owner |
| --- | --- | --- |
| Bex sees the mark on its own file and shows a line in Settings, About, with a button that opens the Properties of `bex.exe`, where the person ticks Unblock | Ends the repeated question for people who have a marked copy. The person decides, and a company that hides Unblock keeps its rule | A yes. It is a small feature; reading the mark must not happen on the main thread |
| Bex removes its own mark. **We advise against it** | Would end the question from the second start on | Nothing; please do not choose it. Malware does [the same](https://attack.mitre.org/techniques/T1553/005/), [Elastic publishes a rule](https://www.elastic.co/guide/en/security/8.19/mark-of-the-web-removal-by-an-unusual-process.html) that raises an alarm when an unusual program does it, and it goes around companies that hide Unblock |
| Sign with a certificate from the company's own authority | Without internet neither window goes away, as far as tried. Useful if IT allows programs by publisher: one rule instead of one for each version (our conclusion). Worthless outside the company | IT issues the certificate, keeps the key and signs each version |
| Sign with a certificate from a public authority | Without internet probably the same blue window with a name in it (our conclusion), but the 24 seconds of section 11 should go: seen with another signed program, not with Bex. With internet the name at once, and fewer warnings after weeks and hundreds of installs (documented). Smart App Control accepts it (documented) | A choice from the list below, a name that everybody sees, perhaps money |

### If we sign with a public certificate

- Windows judges the file and the signer. Unsigned, [each version starts at zero](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation);
  with one steady signer the reputation carries over. **The dearer EV certificates no longer give an advantage** with
  SmartScreen (documented by Microsoft).
- The key must be in certified hardware or a cloud service, and certificates issued since March 2026 last at most 460 days
  ([CA/Browser Forum](https://cabforum.org/working-groups/code-signing/requirements)). Sign with a time stamp, compute the
  checksums after signing, and keep the name the same when renewing.
- A PC that never had internet may lack a newer root certificate and then not show the name, until IT installs it (our
  conclusion).

| Offer, read on 25 December 2026 | Price | Condition, and the name people see |
| --- | --- | --- |
| [SignPath Foundation](https://signpath.org) | Free | Open source with an approved licence and a build that can be traced. Windows shows "SignPath Foundation" as the publisher |
| Certum Open Source, cloud | 49 euros | Open source. The certificate shows the person's own name, after "Open Source Developer" |
| [Microsoft Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart) | 9.99 dollars a month | Registered organisations in the countries listed there; private persons only in the US and Canada. Another Microsoft page lists fewer countries, and only the sign-up will tell |
| Certum Standard, cloud | from 209 euros | |
| SSL.com OV | 129 dollars a year, plus a key store | |
| Sectigo OV | about 536 dollars a year, for five years | |

The two offers for open source need a licence for Bex first: the repository has no `LICENSE` file for Bex itself.

## 9. What nobody has tried

1. Windows 10, all of it.
2. A PC in a company domain: the policy sent by the domain, and the two Edge policies that Edge ignored outside one.
3. An Intel PC, and a PC that has no network at all.
4. A web server or file server on another computer; a DFS name; and the real group policy for a share by its name with dots.
5. An IP address in the zone list for a share on Windows 10, or on a second Windows 11 PC. Microsoft's page says that it does
   not work for shares.
6. The short name on a PC in a domain, or on a network of the type Private. A short name written into the zone list.
7. The zip together with the policy under Computer Configuration, with an IP address, with the setting made by hand, or with
   the value 2 (Trusted sites); Bex started from inside the opened zip, without unpacking it.
8. A download with `*.corp.example` or with a range of addresses in the list.
9. `ExemptFileTypeDownloadWarnings` and `LowRiskFileTypes`; the policy set in the Group Policy editor.
10. The blue window for a page over https with nothing set. Windows was only asked for the zone: internet, as with http.
11. More than one start for the unblocked `bex.exe`.
12. Whether Windows really signs in by itself to the named site.
13. A company's certificate, or `bex.exe` with a public one (section 11 has another program with a public one); the signer in the machine's Trusted Publishers; a signed copy with internet.
14. Chrome, Firefox, mail, chat, a USB stick, IT's distribution tools.
15. The policy, or the setting made by hand, with "Automatically detect intranet network" switched on, on a PC outside a
    domain.
16. Whether Edge must really be restarted after the policy has arrived, and whether a new list switches off the sites that
    people added themselves.

## 10. Sentences for the README.txt in the package

For whoever builds the next package. "Old" is the text of the package 0.1.3. The new sentences follow what sections 1 to 4
say, with the results of the third run; if one of the open points in section 9 is tried first, take its result instead.

**STARTING IT, end of step 1.** Old:

```text
If there is no "Unblock", it is not needed.
```

New:

```text
If there is no "Unblock", the zip is normally clean. If Windows still asks when
you start Bex from your own disk, your IT department has probably hidden
"Unblock": ask them.
```

**STARTING IT, end of the paragraph after step 3.** Old:

```text
Copy it to the PC's own drive instead of starting it from a network share: it
starts faster, and Windows asks fewer questions.
```

New:

```text
Copy it to the PC's own drive instead of starting it from a network share: it
starts faster. Then right click the copy, Properties: if there is an "Unblock" at
the bottom, tick it and press OK, or Windows may ask at every start.
```

**WHAT WINDOWS MAY ASK, first point.** Old:

```text
- Copied from a USB stick, or from a share that belongs to your company network:
  usually no question at all. For some shares Windows shows "Open File -
  Security Warning, Unknown Publisher". Press Run.
```

New:

```text
- Copied from a USB stick: normally no question, if the file was unblocked before
  it was copied there. We have not tried it.

- From a network share: if Windows treats the share as the internet, "Open File -
  Security Warning" comes every time you start Bex there: press Run. If you copy
  it from there with File Explorer, the copy is marked: unblock the copy once.
  This is so for a server name with dots (\\files.company.local\share) and for an
  IP address, also behind a drive letter. A short name (\\server\share) counts as
  local, by Microsoft's description, on a PC in your company's domain or on a
  network that the company manages; we have not seen one. On other PCs Windows can
  ask there too. Your IT department should be able to end it, with the policy
  "Site to Zone Assignment List", the server's exact name and the value 1. Use the
  name, not the IP address: Microsoft says that an IP address has no effect for
  shares, although it worked on our Windows 11 test PC.
```

**WHAT WINDOWS MAY ASK, second point, about files that came by browser, mail or chat.** Old:

```text
In one of our tests Windows asked at every start, in another not once.
```

New:

```text
Without internet it asked at every start in our tests, also after Run. With
internet it did not ask in our tests on Windows 11, but do not count on that.
If your company gives Bex out on an internal web page, your IT department can end
the question for everybody: the policy "Site to Zone Assignment List" with the
page's address and the value 1 (Local intranet). Then close Edge, open it again
and download Bex again. We saw this work on Windows 11, for bex.exe and for the
zip of version 0.1.3, but did not try it on Windows 10 or in a company domain.
```

The sentence after it in 0.1.3, "To be rid of the question, unblock the zip before you unpack it", stays. The third run saw
that it is right, and that a zip which was not unblocked makes Windows ask at every start.

**WHAT WINDOWS MAY ASK, the point about Edge.** Nothing is replaced. New at its end:

```text
Without internet Edge says "Microsoft Defender SmartScreen was not able to scan
bex.exe" instead. Click the three dots there, then "Keep". It does not ask a
second time. About the zip it said nothing in our tests.
```

**STARTING IT, the paragraph about the very first start.** Its text in the package 0.1.5:

```text
The very first start on a PC can take 5 to 12 seconds before any window shows,
most likely because Windows checks a program it has never seen. Wait, and do not
click again. In our tests later starts took 0.1 to 0.2 seconds, and the first one
after a restart of the PC about 0.75 seconds.
```

New, from section 11:

```text
At the very first start nothing may show for a long time. Before Windows runs a
program it has never seen, it asks Microsoft's servers about it, and without
internet it waits for an answer that never comes. Bex can't show anything then,
because Windows has not started it yet. Wait, and do not click again.

In our tests on Windows 11 it took 1 to 2 seconds with internet, and about 6 for
a file that was not unblocked, with Windows' question in between. Without internet
it took 24 seconds for an unblocked bex.exe. For one that was not unblocked it
took about 80 seconds: 22 of nothing, then Windows' blue window, and after "Run"
almost a minute of nothing. The second start of that file took 47 seconds. So
unblock it first, as in step 1. An unblocked file starts at once from the second
time on. If nothing has come after about two minutes, look in the Task Manager for
bex.exe. If it is not there, start it once more, or ask your IT department.

On a PC that your company manages, and on Windows 10, we expect less: no wait for
an unblocked file. We have not seen either. The README on the web page of Bex says
how to test it, and what your IT department can do.
```

## 11. The wait at the first start

Measured on 25 December 2026, between about 10:00 and 11:50, and again between 15:30 and 16:45. The question here is not what Windows asks but how long
nothing shows. The answer in one sentence: **Windows waits for Microsoft's servers before it lets the process exist.** It is
not Bex, whose `main` runs about 30 ms after that, and only to a small part the work of a virus scan.

### How it was measured

- **PCs:** clones of one Windows 11 Pro 24H2 VM (26100, ARM64, 4 cores) on a busy Mac. Defender as shipped, with tamper
  protection on, engine 1.1.26110.12. **Smart App Control in evaluation mode.** That decides the largest number below.
- **Program:** `bex.exe` 0.1.5, 45 MB, ARM64, unsigned, unless a table says otherwise. Windows remembers what it has checked, so
  a "new" file is a copy with 64 random bytes added at its end.
- **Time:** from the request to start until Bex's `main`, or until the program had ended where the table says so. These starts
  were made by a program (`CreateProcess`), which does not involve SmartScreen. Only table D is what a double-click does.
- **Without internet** means one of three things, and they behave very differently. *Packets dropped*: names are found, and
  nothing that is sent gets an answer; a connection attempt gives up after 21 s. *No such name*: the name server says at
  once that the name does not exist (NXDOMAIN). *Refused*: the name leads to a place that nobody serves; it was imitated with
  a port of the PC itself. A firewall that really sends a rejection was not tried.
- **Who:** four engineers, one after the other: [P], [M], [R] and [F] in the tables. For [F] a program pressed Run, within one to
  two seconds. Runs before the network adapter was
  restarted were thrown away, because Defender's open connection had survived the cut.

The report of [P] and [M] is `start-first-start.json` in `~/.cache/bex/qa/reports`, that of [R] `fast-words-review.json`. The scripts
are in `~/.cache/bex/out`: `start-kit/first-start`, `fast-review-words` and, for [F], `fast-repair-words`. Neither is in the repository.

### The five waits

| Wait | How long, packets dropped | For which files | How often | Where it exists |
| --- | --- | --- | --- | --- |
| **SmartScreen**, before its window (`checkappexec.microsoft.com`, asked by `smartscreen.exe`) | About 21 s | Marked as internet, started by double-click | **At every start** | Windows 10 and 11 (Windows 10 documented, not seen) |
| **After Run** (`sfdataservice.microsoft.com`, asked by the program that starts the file, so by Explorer after a double-click) | About 21 s | The same | **At every start** | Seen in Windows 11 24H2. Whether Windows 10 has it, we don't know: we found no page of Microsoft's that names the address |
| **Smart App Control** | 24.3 s: three questions of 8.0 s each | Every program file without a trusted public signature, marked or not | Once per file | Windows 11 only, and off on PCs in enterprise management (documented) |
| **Defender's cloud check** (`wdcp.microsoft.com`, `wdcpalt.microsoft.com`) | 10.6 s. Windows shows a small notice, "Security scan required … could take up to 10 seconds" | Any mark: `ZoneId` 1, 2 or 3 | Once per file | Windows 10 and 11 with Defender (Windows 10 documented, not seen) |
| **Defender's own scan** | About 1 s for 45 MB, growing with size: 10 to 15 ms per MB with the cloud switched off, 20 to 30 ms with internet. This one is work, not waiting | Every new file | Once per file | The same |

With internet the questions together cost about 0.4 s, for a program of 47 KB too.

That the 24 s belong to Smart App Control is in Windows' own trace: Code Integrity names the policy
`VerifiedAndReputableDesktopEvaluation` three times, 8.1 s apart, and gives a total of 24.35 s. Defender's recording shows
three scans of 10.8 to 10.9 s in the same time, 8 s apart, and only 2 to 3 s of processor time.

### A. With internet [P]

| File | Starts | Request to `main` |
| --- | --- | --- |
| `bex.exe`, new, no mark | 10 | Median 1.52 s (1.32 to 2.10). First picture: median 1.8 s (1.4 to 3.2) |
| The same file, second start | 4 | 21 to 32 ms |
| Marked, zones 1, 2 and 3 | 9 | 2.25 to 2.68 s, one of them 3.96 s |
| A program of 47 KB (until it ended) | About 25 | 0.4 to 1.0 s |
| `bex-cli.exe`, 25 MB (until it ended) | 5 | 0.99 to 1.23 s |
| `bex.exe` with 100 MB of noise added | 2 | 3.6 and 4.5 s |
| The x86-64 `bex.exe`, 52 MB, translated by Windows | 2 | 2.0 and 2.3 s |
| Signed, with a certificate that only this PC trusts | 2 | 1.3 and 1.7 s |
| In a folder that Defender excludes | 2 | 1.3 and 1.6 s |
| From `\\localhost`, as a share | 2 | 1.8 and 2.1 s |
| Out of a zip | 2 | 1.4 and 1.6 s |
| Left on the disk for 25 s first | 2 | 1.4 and 1.5 s |

### B. Packets dropped

| File | Starts | Request to `main` |
| --- | --- | --- |
| `bex.exe`, new, no mark | 6 [P, M] | 24.3 to 24.5 s |
| Marked, zones 1, 2 and 3 | 9 [P, M] | 35.0 to 35.4 s |
| The same file, second and third start | 3 [M] | 27 to 40 ms |
| A copy of a file that had been started | 1 [P] | 24.4 s |
| A program of 47 KB | 1 [P] | 24.1 s |
| Excluded folder, no mark | 3 [P] | 24.4 s |
| Excluded folder, marked | 2 [P, M] | 24.4 s, so the 10.6 s are gone |
| Certificate that only this PC trusts | 1 [P] | 24.4 s |
| From a share; 40 s on the disk first | 1 each [P] | 24.8 s; 24.3 s |
| Marked, "block at first sight" off; samples never sent | 1 each [P] | 35.2 s; 35.1 s |
| Defender's cloud protection off, no mark | 4 [P] | 0.51 to 0.57 s |
| Defender's cloud protection off, marked | 4 [P] | 0.53 to 0.69 s |
| Cloud protection off: 47 KB; 25 MB; `bex.exe` and 100 MB | 3 each [P] | 0.1 s; 0.3 to 0.5 s; 1.5 to 2.2 s |
| A new unsigned DLL, when it is loaded, also in an excluded folder | 3 [M] | 8.0 to 8.1 s each |

### C. How the network says no: started by a script, without SmartScreen [M]

Three rounds, the first two rows in turns.

| Network | No mark | Marked | 47 KB |
| --- | --- | --- | --- |
| Refused | 24.4 to 24.6 s | 33.1 to 34.0 s | 24.2 s |
| No such name | 0.98 to 1.46 s | 1.6 to 2.4 s | 0.1 s |
| The name server does not answer at all [P, 3 starts] | 20.4, 1.4 and 13.3 s | Not tried | Not tried |

"No such name" was said about every name, by a small name server written for the test, and not only about Microsoft's names.

Other answers of the name server, for a marked file, in turns [R]: `REFUSED` 2.0 to 2.1 s, "no such name" 1.7 to 2.2 s, "the name
exists but has no address" 1.8 to 2.2 s, `SERVFAIL` 2.1 to 2.5 s (three starts each), against 35.6 s with packets dropped (one).
So any answer that comes at once and has no address ends the waits.

### D. A real double-click [M]

`bex.exe` with the internet mark, the blue window answered with Run. **One run each.**

| Case | Blue window after | Bex's window after |
| --- | --- | --- |
| Packets dropped, first start | 21.8 s | **79.7 s**, with the click on Run at about 25 s |
| Packets dropped, second start of the same file | 22.4 s | **54.5 s**, with the click at about 33 s |
| No such name, new file | 0.8 s | **4.2 s** |

An earlier try at the first case had the blue window at 22 s and was cut off by the script. In the second case the network
came back 6 s before Bex appeared, and about 10 s of its 54 are the late click. Pictures, outside the repository:
`shots/start/first-start/1-smartscreen-and-defender-scan-notice.jpg` and `2-after-run-nothing-for-the-rest.jpg`.

**The same again, with Run pressed at once [F].** One run each unless it says two, with `smartscreen.exe` ended
before each start. The starts came from a new process each time, except the rows "Internet" and "Three names". The Mac was busier
than before (load 20 to 58), so the short times are longer than they would be on a quiet one. Seconds until the blue window, and until
Bex's window:

| Network | First start: blue window | Bex | Second start: blue window | Bex |
| --- | --- | --- | --- | --- |
| Internet (two runs) | 0.9, 1.0 | **6.2, 6.2** | 1.0, 1.0 | **4.3, 5.3** |
| Packets dropped | 22.4 | **83.2** | 22.3 | **47.2** |
| Refused | 3.0 | **42.5** | 3.7 | **11.1** |
| Four names: no such name | 1.9 | **9.6** | 0.9 | **3.9** |
| Four names: `REFUSED` | 2.6 | **11.1** | 4.0 | **8.2** |
| Four names: exists, no address | 1.6 | **12.4** | 1.8 | **6.2** |
| Four names: `SERVFAIL` | 1.8 | **7.9** | 0.9 | **5.4** |
| Four names: no such name, started by Explorer | 2.1 | **9.4** | 1.9 | **6.1** |
| Three names only, without `sfdataservice`: no such name (two runs) | 1.0, 0.8 | **28.3, 27.2** | 1.1 | **24.2** |
| Three names only: `REFUSED` | 1.1 | **28.0** | 0.9 | **24.8** |
| Three names only: `SERVFAIL` | 1.3 | **29.5** | Not run | |

For "four names" and "three names" every other name led to an address that never answers, as in a network that drops packets.
"Refused" means the connection was refused, for all names. [R] had the blue window after 3.8 and 2.7 s with a refused
connection, against 22.4 s with packets dropped. With packets dropped and the start through Explorer, a third start took 35.4 s,
with only 8 s after Run instead of 22; why is not known.

**The fourth name.** The first version of this section said that SmartScreen asks its own server again after Run. It does not:
in that time the program that starts the file asks for `sfdataservice.microsoft.com` and tries to connect there (seen in the list
of names asked for, and in the list of open connections with their processes, for PowerShell and for Explorer). The test of
the morning had said "no such name" about every name and so could not show it.

**A program keeps the old address.** After the name server had begun to say "no such name", a PowerShell that had been running
before still waited 22 s after Run, a minute and a half later. Explorer starts what people double-click, and it runs since the
sign-in. So after a change at the name server, restart the PC before judging it.

### E. A public signature, packets dropped [M]

We have no public certificate, so PuTTY's `plink.exe` (0.9 MB) stood in: made new with its signature still valid, against
the same file with the signature removed. The times are until the start was allowed.

| | Signed | Signature removed |
| --- | --- | --- |
| No mark | 36 and 30 ms | 24,071 and 24,053 ms |
| Marked | 35 ms | 24,102 ms, and about 10 s before that, when the script read the file |

### What ends the waits

| Measure | Ends | Leaves | How sure |
| --- | --- | --- | --- |
| **No mark on the file** (unblocked before the first start, or the page in Local intranet) | The two waits of 21 s around the blue window at every start, and Defender's 10.6 s | Smart App Control's 24 s, once per file | Files without a mark were measured. The download with the policy was not repeated for this |
| **The name server gives a quick answer without an address** for all four: `wdcp.microsoft.com`, `wdcpalt.microsoft.com`, `checkappexec.microsoft.com`, `sfdataservice.microsoft.com`. "No such name", `REFUSED`, `SERVFAIL` and "exists, no address" all worked. Only for PCs without internet: elsewhere it takes cloud protection away | By double-click about 80 s down to 8 to 12 s (4.2 s on a quieter Mac), and the second start from 47 to 4 to 8 s; by script 24.4 to 1.0-1.5 s without a mark, 35 to 1.6-2.5 s with one | The blue window itself | Measured with a small name server of our own, one double-click for each answer |
| **The firewall refuses the connection** instead of dropping it | Most of the two waits around the blue window: 47 to 11 s at the second start, about 80 to 43 s at the first | Smart App Control and Defender (24 s without a mark, 33 to 34 s with one) | One double-click each, imitated |
| **Defender's cloud protection off** | 24 s and 10.6 s, down to 0.5-0.7 s | The two waits around the blue window | Measured with Defender's local setting (`MAPSReporting` 0), not with the group policy. Weakens the PC wherever it does have internet |
| **Bex's folder excluded in Defender** | The 10.6 s | The 24 s, and by our conclusion the two around the blue window | Two starts |
| **A public signature** | The 24 s, probably also the 10.6 s | Probably the blue window and its waits | Seen with `plink.exe`. The 10.6 s may depend on a well-known signer. A PC that never had internet may lack the root certificate |

**Trusted sites (value `2`) are second best here.** They end the blue window (section 2), but the file keeps a mark, and
any mark costs the 10.6 s. This is a reason for the value `1`.

**What does not help:** a smaller program (47 KB waits 24 s too), a zip, a share, a certificate that only the PC trusts,
and "block at first sight" off (one start).

**For Bex itself:** it stays one file. On a PC with Smart App Control and no internet each new unsigned DLL cost another 8 s,
and each new program 24 s, so a small starter in front of Bex would make the first start slower.

### What to expect on a company PC and on Windows 10

Reasoned, not seen:

- Smart App Control is off on managed PCs and does not exist in Windows 10. So a file without a mark should start after a
  second or two.
- A marked one should wait 10.6 s for Defender, and by double-click 2 × 21 s around the blue window where the network drops packets:
  about 50 s at the first start and 45 at each later one. Where the network refuses, about 40 of these go: some 20 s at the first
  start and 10 later. Whether the second 21 s (`sfdataservice`) exist in Windows 10 is not known.
- 1.5 + 10.6 = 12 s fits the "5 to 12 seconds" that this project wrote until 0.1.5. That is a sum, not an observation.
- With another antivirus Defender's part should not apply, but that program may have a wait of its own.

**A quick test:** `Test-NetConnection wdcp.microsoft.com -Port 443` in PowerShell.

- "Name resolution of … failed" at once: the waits should be small.
- The same words after several seconds: the name server does not answer, the last row of table C. An unblocked file waited
  1 to 20 s there.
- "TCP connect to … failed" after 20 to 30 seconds: this PC has the problem.
- The same words within a few seconds: the connection is refused. The waits around the blue window should be short, and those
  of Smart App Control and Defender stay.

What the command says was looked at on the test PCs, on a very busy Mac: at once for a name that does not exist, also for the
answers `REFUSED` and `SERVFAIL`; 26 s for an address that never answers; and 6 s for a refused connection. The slow name server
was not tried with this command. What it means for the waits is our conclusion from tables C and D. `docs/testing/windows-10.md`,
steps 39 to 46, has the longer test.

### What was not tried

1. Windows 10, an Intel PC, a managed PC or one in a domain, a proxy, another antivirus.
2. Any way of setting the answer up on a real name server. Microsoft's page of
   [Add-DnsServerQueryResolutionPolicy](https://learn.microsoft.com/en-us/powershell/module/dnsserver/add-dnsserverqueryresolutionpolicy)
   says that `DENY` returns `REFUSED`, and in its list of parameters that it responds with `SERV_FAIL`. Both answers worked with our
   name server. `IGNORE` gives no answer at all, which is the slow case. An empty zone named after the host says "the name exists
   and has no address" ([RFC 2308](https://www.rfc-editor.org/rfc/rfc2308), NODATA), which worked too.
3. The group policy "Join Microsoft MAPS".
4. `bex.exe` with a public certificate; allowing it by hash or certificate, which as far as we know needs Defender for
   Endpoint.
5. Smart App Control off, on purpose: it may not be possible to put back. SmartScreen off. Real-time protection off.
6. The same right after a restart of Windows, and whether a restart or new virus definitions bring the wait back.
7. Defender's cloud time-out. By Microsoft's page it can only be made longer than 10 s.
8. More than one or two runs of each double-click. `sfdataservice.microsoft.com` alone, without the other three.

### Sources

- [Eric Lawrence on Smart App Control](https://textslashplain.com/2026/04/28/smart-app-control/): it asks the cloud about unsigned
  code, DLLs too. He also says that it can ask with Defender's cloud protection off; on our PCs switching that off ended the
  wait.
- Microsoft: [Smart App Control](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/smart-app-control)
  (off in enterprise management), and [for developers](https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview)
  (evaluation mode; a signature of a trusted authority is enough).
- Microsoft: [block at first sight](https://learn.microsoft.com/en-us/defender-endpoint/configure-block-at-first-sight-microsoft-defender-antivirus)
  (documented for files from the internet zone; we saw the wait with zones 1 and 2 as well), its
  [time-out](https://learn.microsoft.com/en-us/defender-endpoint/configure-cloud-block-timeout-period-microsoft-defender-antivirus),
  [cloud protection](https://learn.microsoft.com/en-us/defender-endpoint/cloud-protection-configure) and
  [tamper protection](https://learn.microsoft.com/en-us/defender-endpoint/tamper-protection-overview).
- [Others with slow first starts](https://learn.microsoft.com/en-us/answers/questions/2028859/windows-11-23h2-and-cryptsvc-huge-delays-in-softwa),
  ended by switching Smart App Control off.
