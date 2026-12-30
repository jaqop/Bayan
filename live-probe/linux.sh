export DEBIAN_FRONTEND=noninteractive
apt-get -q update && apt-get -qy install --no-install-recommends openssh-server vim-tiny less htop tmux inetutils-telnetd xinetd python3 locales >/tmp/apt.log 2>&1 || tail -20 /tmp/apt.log
locale-gen en_US.UTF-8
echo 'LANG=en_US.UTF-8' > /etc/default/locale
useradd -m -s /bin/bash lin; echo "lin:$1" | chpasswd
mkdir -p /run/sshd /home/lin/.ssh '/home/lin/مجلد عربي' '/home/lin/two words'
echo 'نص عربي' > '/home/lin/مجلد عربي/تقرير.txt'
echo plain > /home/lin/plain.txt; echo q > "/home/lin/it's \"q\".txt"
echo sp > '/home/lin/two words/my file.txt'
echo glob > '/home/lin/a[1]*.txt'
head -c 300000000 /dev/urandom > /home/lin/big.bin
chown -R lin:lin /home/lin
cat > /etc/ssh/sshd_config.d/t.conf <<X
Port 2200
ListenAddress 127.0.0.1
PasswordAuthentication yes
AllowTcpForwarding yes
X
ssh-keygen -A
mkdir -m 700 /home/lin/locked; /usr/sbin/sshd -E /tmp/sshd.log; echo sshd $?
cat > /etc/xinetd.d/telnet <<X
service telnet
{
 type = UNLISTED
 port = 2323
 bind = 127.0.0.1
 socket_type = stream
 protocol = tcp
 wait = no
 user = root
 server = /usr/sbin/telnetd
}
X
ls -l /usr/sbin/*telnetd; xinetd; echo xinetd $?
sleep 1; ss -ltn 2>/dev/null || cat /proc/net/tcp
