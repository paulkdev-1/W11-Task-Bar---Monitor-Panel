"""Packs the zip for other people:  python pack.py <monitor-panel.exe> <windows crate's license-mit>"""
import getpass, re, sys, zipfile, pathlib
here = pathlib.Path(__file__).parent
exe, crate_license = map(pathlib.Path, sys.argv[1:3])
version = re.search(r'^version = "(.+?)"', (here / 'Cargo.toml').read_text('utf-8'), re.M)[1]
data = exe.read_bytes()
me = getpass.getuser()
for private in (me.encode(), me.encode('utf-16le')):
    assert private not in data, 'the program holds a personal name: build with --remap-path-prefix'
assert b'VCRUNTIME140' not in data, 'the program needs extra Microsoft files: build with crt-static'
others = ('Monitor Panel is built with these, which have licenses of their own.\n\n'
          'THE RUST STANDARD LIBRARY\nCopyright (c) The Rust Project Contributors. Used under the MIT license (terms as below).\n'
          'https://github.com/rust-lang/rust\n\n'
          'THE "WINDOWS" LIBRARY FOR RUST\nhttps://github.com/microsoft/windows-rs\n\n' + crate_license.read_text('utf-8'))
text = lambda t: t.replace('\r\n', '\n').replace('\n', '\r\n').encode('utf-8')
out = here / 'Release' / f'Monitor Panel {version}.zip'
out.parent.mkdir(exist_ok=True)
with zipfile.ZipFile(out, 'w', zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    z.writestr('Monitor Panel/monitor-panel.exe', data)
    for name in ('READ ME.txt', 'LICENSE.txt'):
        z.writestr('Monitor Panel/' + name, text((here / name).read_text('utf-8')))
    for name in ('install.sh', 'uninstall.sh'):  # Git Bash needs plain line endings
        z.writestr('Monitor Panel/' + name, (here / name).read_bytes().replace(b'\r\n', b'\n'))
    z.writestr('Monitor Panel/OTHER LICENSES.txt', text(others))
print(out.name, out.stat().st_size, 'bytes'); print(*zipfile.ZipFile(out).namelist(), sep='\n')
