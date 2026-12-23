Bundled driver payload for Palingenesis
=======================================

Layout (shipped as <install-dir>\Drivers\)

  Builtin\                  Bundled drivers owned by Palingenesis; do not edit.
    Win7\
      nvme\                 Windows 7 x64 NVMe hotfix CABs
                            Windows6.1-KB2990941-v3-x64.cab
                            Windows6.1-KB3087873-v2-x64.cab
      usb3\                 13 Windows 7 x64/x86 USB3 WHQL driver packages
    Win10\
      storage_controller\   Intel RST/VMD packages (Microsoft Update Catalog)
    Win11\
      storage_controller\   Same Intel RST/VMD packages, selected for Win11
  User\                     User-supplied drivers; not covered by manifest.json
    Win7\                   Used when installing Windows 7
    Win10\                  Used when installing Windows 10
    Win11\                  Used when installing Windows 11
  manifest.json             SHA-256 / size / hardware-ID lock for Builtin files
  README.txt                This file

Provenance
  Builtin\Win7\nvme\, Builtin\Win7\usb3\
                        Copied byte-for-byte from NORMAL-EX/LetRecovery
                        (https://github.com/NORMAL-EX/LetRecovery, main @ 93d383e)
                        drivers; verified against its
                        docs/WINDOWS7_DRIVERS.lock.json (112/112 files OK).
                        Upstream files remain under Microsoft / vendor licenses;
                        keep NOTICE/License files with the packages.
  Builtin\Win10\storage_controller\, Builtin\Win11\storage_controller\
                        Downloaded from Microsoft Update Catalog using the
                        update IDs recorded in manifest.json, extracted from the
                        official Catalog CABs, and verified against the source
                        CAB SHA-256 values; NOTICE.txt added per package.
                        intel-vmd-11th      20.2.4.1019   update d4c52691-b507-4a37-bce7-b018cd40b4d9
                        intel-vmd-current   20.2.12.1036  update d3ccf9fc-2543-4b7b-9ff0-369264a693be

Rules
  - Do not edit binary files, CAT files, INF files or signatures.
  - Do not add user drivers under Builtin\; put them under User\Win7, User\Win10 or User\Win11.
  - User\ contents are ignored by manifest verification and scanned only for the
    matching target Windows version.
  - Never recursively inject storage_controller: match by PCI hardware ID.
  - ISO/archive redistribution must retain this file, NOTICE.txt and the
    original package licenses.
  - The main Palingenesis program is licensed under PolyForm Noncommercial
    1.0.0. That license does not cover Builtin\ drivers: they remain under
    their original Microsoft / hardware vendor licenses.
  - Drivers under User\ are supplied by the user, who is responsible for their
    provenance and license compliance.
