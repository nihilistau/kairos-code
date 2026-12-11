import React from 'react'
import { createRoot } from 'react-dom/client'
import '@fontsource-variable/inter'
import '@fontsource-variable/source-serif-4'
import '@fontsource-variable/jetbrains-mono'
import './desk.css'
import { takeToken } from './api.js'
import App from './App.jsx'

takeToken()
createRoot(document.getElementById('root')).render(<App />)
