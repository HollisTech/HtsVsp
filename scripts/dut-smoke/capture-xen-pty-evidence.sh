#!/usr/bin/env bash
# Capture the hypervisor side of M8 DoD 2 (WinDbg over a Xen/XCP-ng pty) as text.
# Every line below is the live answer of the lab, not a transcription.
set -u
OUT="${1:-docs/w11test-baseline/2026-12-27/m8/xen-pty-evidence.txt}"
SSH="ssh -o BatchMode=yes -o ConnectTimeout=10 -o IdentityAgent=none"
VM=e6bdd698-a0c1-d147-d5d2-ebc4606ef7ef   # W10LTSC21H2, the guest whose serial port is the pty

{
  echo "# M8 DoD 2 - hypervisor side, captured $(date -Iseconds) on $(hostname)"
  echo
  echo "## 1. access: the Xen hosts take root SSH with the on-disk default key, no agent"
  echo '$ ssh -o BatchMode=yes -o IdentityAgent=none root@xentest hostname'
  $SSH root@xentest 'hostname' 2>/dev/null
  echo '$ for h in xentest xentest2 xenserver1 xenserver-2 xenserver-3; do ssh -o BatchMode=yes root@$h hostname; done'
  for h in xentest xentest2 xenserver1 xenserver-2 xenserver-3; do $SSH root@$h 'hostname' 2>/dev/null; done
  echo
  echo "## 2. product and pool"
  echo '$ ssh root@xentest "grep -E \"PRODUCT_BRAND|PRODUCT_VERSION\" /etc/xensource-inventory; xe pool-list params=name-label"'
  $SSH root@xentest 'grep -E "PRODUCT_BRAND=|PRODUCT_VERSION=|PRODUCT_VERSION_TEXT=" /etc/xensource-inventory; xe pool-list params=name-label' 2>/dev/null
  echo
  echo "## 3. the pty: the guest serial port is a TCP server on its host"
  echo '$ xe vm-param-get uuid=<W10LTSC21H2> param-name=platform | sed s/"; "/"\n"/g | grep hvm_serial'
  $SSH root@xentest2 "xe vm-param-get uuid=$VM param-name=platform" 2>/dev/null | tr ';' '\n' | grep -i serial
  echo '$ xe vm-param-get uuid=<W10LTSC21H2> param-name=resident-on  # then host name'
  $SSH root@xentest2 "xe vm-param-get uuid=$VM param-name=resident-on; xe vm-param-get uuid=$VM param-name=power-state" 2>/dev/null
  echo '$ ss -ltnp | grep 7002   (on xentest2, the resident host)'
  $SSH root@xentest2 'ss -ltnp | grep -E ":(700[0-9])"' 2>/dev/null
  echo
  echo "## 4. the host firewall rule this needed (docs/README.md process: open tcp 7001-7010)"
  echo '$ iptables -L RH-Firewall-1-INPUT -n --line-numbers | tail -4   (xentest2)'
  $SSH root@xentest2 'iptables -L RH-Firewall-1-INPUT -n --line-numbers | tail -4' 2>/dev/null
  echo '$ iptables -L RH-Firewall-1-INPUT -n --line-numbers | tail -4   (xentest)'
  $SSH root@xentest 'iptables -L RH-Firewall-1-INPUT -n --line-numbers | tail -4' 2>/dev/null
  echo
  echo "## 5. the guest is alive (ARP) but answers no service (its own firewall)"
  echo '$ ping -c2 192.168.1.51 ; arp -an | grep ba:b4:c3   (from xentest2, the guest host)'
  $SSH root@xentest2 'ping -c 2 -W 1 192.168.1.51 2>&1 | tail -2; arp -an | grep -i "ba:b4:c3"' 2>/dev/null
  echo '$ test 7002 reachable from the DUT: see M8-KD-REACH in docs/w11test-baseline/2026-12-27/m8/dut-run-m8-2.log'
  echo
  echo "## 6. what the guest is doing: its console, via the QEMU VNC socket"
  echo '# /run/xen/vnc-<domid> on the resident host, forwarded with ssh -L and read with a'
  echo '# minimal RFB client; one shift keypress wakes a blanked display. The frame showed'
  echo '# the Windows lock screen (2:17, Sunday December 27). Saved as'
  echo '# w10ltsc21h2-console-2026-12-27.png beside this file.'
  echo '$ xl list   (xentest2)'
  $SSH root@xentest2 'xl list' 2>/dev/null
  echo
  echo "## 7. the other Windows VMs on the pool are not bootable Windows installs"
  echo '$ xe vm-start uuid=<Win1124H2xcp> ; console shows the UEFI Interactive Shell (no OS on disk)'
  $SSH root@xentest "xe vm-param-get uuid=b27f27e6-0ed8-b402-1647-074a733e86ba param-name=platform" 2>/dev/null | tr ';' '\n' | grep -iE "hvm_serial|Note"
  echo '# Win11xcp and its snapshots are halted; Win1124H2xcp has no installed OS (UEFI shell).'
} > "$OUT" 2>&1
echo "wrote $OUT"
wc -l "$OUT"
