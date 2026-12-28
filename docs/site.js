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
const [guides,weather] = document.querySelectorAll('.demo input')
const result = document.querySelector('output')
document.querySelector('.demo').onchange = () => {
  result.textContent = [
    guides.checked && 'Find a spot away from city lights. Give your eyes twenty minutes to adjust.',
    weather.checked && 'Clouds clear after 10 pm. Bring a warm layer.'
  ].filter(Boolean).join(' ') || 'No folders shared. The agent has no trip notes to summarize.'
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
