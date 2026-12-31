const menu = document.querySelector('.menu')
const dialog = document.querySelector('dialog')
const video = dialog.querySelector('video')
const motion = matchMedia('(prefers-reduced-motion: no-preference)')
function reveal(element) {
  if (motion.matches) element.animate([{opacity:0,transform:'translateY(16px)'},{opacity:1,transform:'none'}],{duration:520,easing:'ease-out'})
}
menu.onclick = () => menu.ariaExpanded = String(menu.ariaExpanded !== 'true')
document.querySelector('#links').onclick = () => menu.ariaExpanded = 'false'
document.addEventListener('keydown', e => {
  if (e.key === 'Escape' && menu.ariaExpanded === 'true') {
    menu.ariaExpanded = 'false'
    menu.focus()
  }
})
document.querySelector('#play').onclick = e => {
  if (!dialog.showModal) return
  e.preventDefault()
  dialog.showModal()
  video.play().catch(() => video.focus())
}
dialog.querySelector('button').onclick = () => dialog.close()
dialog.onclose = () => video.pause()
const shot = document.querySelector('.shot')
const choices = document.querySelectorAll('.choices button')
for (const choice of choices) choice.onclick = () => {
  for (const button of choices) button.ariaPressed = String(choice === button)
  shot.href = shot.firstChild.src = choice.dataset.img
  shot.firstChild.alt = choice.firstChild.textContent
  reveal(shot.firstChild)
}
const [research,clients] = document.querySelectorAll('.demo input')
const result = document.querySelector('output')
document.querySelector('.demo').onchange = () => {
  result.textContent = [
    research.checked && 'Cedar demo — The scanner runs locally. Two scans of one parcel count once.',
    clients.checked && 'Cedar decision — Cedar approved hosting so both shifts see the same count.'
  ].filter(Boolean).join(' ') || 'No matches. Neither folder is shared.'
  const capture = document.querySelector('.scope-capture')
  capture.hidden = !research.checked
  capture.href = capture.firstChild.src = clients.checked ? 'cedar-both.png' : 'cedar-scoped.png'
  capture.firstChild.alt = clients.checked ? 'New key with Cedar and Demos selected' : 'New key with only Demos selected'
  reveal(result)
}
const observer = new IntersectionObserver(entries => {
  for (const entry of entries) if (entry.isIntersecting) {
    reveal(entry.target)
    observer.unobserve(entry.target)
  }
})
document.querySelectorAll('.reveal,.rail a').forEach(el => observer.observe(el))
if (location.hash === '#limits') document.querySelector('#limits').open = true
document.querySelector('a[href="#limits"]').onclick = () => document.querySelector('#limits').open = true

// Keep direct downloads available even if GitHub's public API is rate-limited.
async function updateInstallers() {
  const repo = 'samykabu/clipcatcher'
  const response = await fetch('https://api.github.com/repos/' + repo + '/releases/latest')
  if (!response.ok) return
  const {tag_name, assets} = await response.json()
  const version = /^windows-v(\d+\.\d+\.\d+)$/.exec(tag_name)?.[1]
  if (!version) return
  const releases = 'https://github.com/' + repo + '/releases/'
  if (!assets.some(a => a.name === 'SHA256SUMS.txt')) return
  const links = [...document.querySelectorAll('#download [data-package]')]
  const names = links.map(link => 'ClipCatcher_' + version + '_' + link.dataset.package)
  if (!names.every(name => assets.some(a => a.name === name))) return
  links.forEach((link,i) => {
    link.href = releases + 'download/' + tag_name + '/' + names[i]
    if (names[i].endsWith('.dmg')) link.textContent = 'Download DMG'
    if (names[i].endsWith('.deb')) link.textContent = 'Download DEB'
  })
  const release = document.querySelector('#release')
  release.href = releases + 'tag/' + tag_name
  release.textContent = 'v' + version + ' release page'
}
updateInstallers().catch(() => {}) // Keep the HTML links if the release API is unavailable.
